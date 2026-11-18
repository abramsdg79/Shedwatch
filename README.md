# Sunsynk Monitor

A Rust service with a Svelte dashboard that polls a Sunsynk inverter over Modbus RTU (RS-485 via a Moxa UPort 1150), stores samples in SQLite, serves a web dashboard, and sends Discord alerts (grid loss, low SOC, faults, comms lost, backup runtime, daily summary).

Created by [abramsdg79](https://github.com/abramsdg79) · [MIT licence](LICENSE) · [disclaimer](#disclaimer)

![Live tab: power flow between solar, grid, battery and home, today's totals, backup runtime, timeline and events](docs/screenshots/live.png)

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/battery.png" alt="Battery tab: backup runtime, runtime by load, night battery planner and grid outage report"></td>
    <td width="50%"><img src="docs/screenshots/inverter.png" alt="Inverter tab: health, grid quality, system mode time slots and settings history"></td>
  </tr>
  <tr>
    <td align="center"><b>Battery</b>: runtime, night planner, outages</td>
    <td align="center"><b>Inverter</b>: health, system mode, settings history</td>
  </tr>
</table>

More: [Energy tab](docs/screenshots/energy.png) (daily balance, sizing, cost, solar strings, load heatmap).

## Features
- **Live**: power flow, today's totals, backup runtime at the current draw and at a typical night, timeline and event log.
- **Energy**: daily energy balance, "is the system big enough?" for inverter, battery and solar, prepaid cost and savings, solar string comparison, when the home uses power.
- **Battery**: runtime by load, a night battery planner (what SoC lasts to sunrise), and a grid outage report.
- **Inverter**: temperatures, grid voltage and frequency (sags and swells), the System Mode time slots, and a history of settings changes. Read-only.
- **Discord alerts**: grid lost and restored (with an outage summary), low SoC, faults, comms lost, low backup runtime during an outage, an evening "backup short tonight" check, a daily summary, and notices after a restart.

## Prerequisites
- Rust (rustup), Node 22 (via fnm), `build-essential`, `pkg-config`, `libudev-dev`, `dkms`.

## Driver
The UPort 1150 needs a patched kernel module for RS-485 mode. See [docs/hardware.md](docs/hardware.md) and [deploy/uport1150-rs485/README.md](deploy/uport1150-rs485/README.md).

## Build and install
```
make build          # as your normal user (builds the web UI, then cargo release)
sudo make install   # does not build; needs the release binary to exist
```
Install creates the `sunsynk` user (in `dialout`), copies the binary, systemd unit and udev rule (giving `/dev/sunsynk`), and installs `/etc/sunsynk-monitor/config.toml` (mode 0640, root:sunsynk) only if it does not already exist.

### Updating
Once installed, `./deploy/update.sh` (as your normal user) runs the tests, builds, then with sudo stops the service, backs up the database, installs, starts the service again and checks it is serving. Config and database are kept. `--skip-tests` skips the tests; `--pull` does `git pull --ff-only` first.

### Upgrading
The database schema is migrated on the first start of a newer build, and the migration is one-way: an older build refuses a database at a newer schema (schema 2 adds the settings history and the grid min/max columns). So before installing, `update.sh` copies the database, and its `-wal`/`-shm` files if present, next to it as `sunsynk.db.bak-<rev>-<YYYYmmdd-HHMMSS>` (`sunsynk.db-wal.bak-…`, `sunsynk.db-shm.bak-…`), where `<rev>` is the build being installed. It reads the path from `[storage] path` in the config; set `SUNSYNK_DB` to override it. The backups are not cleaned up; delete old ones yourself.

To roll back:
1. `sudo systemctl stop sunsynk-monitor`
2. Restore the backup from before the upgrade, removing the current `-wal`/`-shm` files first so they are not replayed onto it:
   ```
   cd /var/lib/sunsynk-monitor
   sudo rm -f sunsynk.db-wal sunsynk.db-shm
   sudo cp -p sunsynk.db.bak-<rev>-<stamp> sunsynk.db
   # and, if they were backed up:
   sudo cp -p sunsynk.db-wal.bak-<rev>-<stamp> sunsynk.db-wal
   sudo cp -p sunsynk.db-shm.bak-<rev>-<stamp> sunsynk.db-shm
   ```
   Samples recorded since the upgrade are lost.
3. Check out the older build, `make build`, `sudo make install`, then `sudo systemctl start sunsynk-monitor`.

## Configure
Edit `/etc/sunsynk-monitor/config.toml` (example: `deploy/config.example.toml`). Set `slave_id`, `baud` and the alert thresholds as needed.

### System size
The `[system]` section describes the inverter, battery and panels. The dashboard has four tabs: Live, Energy, Battery and Inverter. Clicking a Today tile on Live opens the Energy tab on that figure: daily history, an "is it big enough?" check, solar strings and the load heatmap, plus the cost card when a `[[tariff]]` is set (below). The Battery tab has the backup runtime, the night battery planner and the grid outage report; the Inverter tab has the health panel (with the inverter's clock), the system mode and time-of-use slots, and the settings history. Set `battery_kwh` to the usable battery size; until then it is estimated from discharges once there is enough to go on.

### Tariff
Add a `[[tariff]]` section (there is a commented example at the end of `deploy/config.example.toml`) to see the Energy tab's cost card in rand, and what the night planner's battery use is worth. Without one the card shows kWh only.

- `blocks` are the prepaid blocks per calendar month: `[kWh in this block, R/kWh]`, cheapest first. Each day's grid import is priced through them in date order, so the block reached carries across the month and starts again on the 1st. The last block's size is ignored (it has no limit).
- `vat` is added to every amount (`0.15`, the default); set `0` if your figures already include VAT. `fixed_monthly` (prorated by days) and `fixed_daily` are shown separately and never counted in "saved", since you pay them either way.
- `from` is the local date the tariff applies from; each day uses the latest tariff whose `from` is on or before it. City Power changes its rates each July, so when they do, add a second `[[tariff]]` with `from = "YYYY-07-01"` and the new figures, and keep the old one so earlier days stay priced at the old rates. Days before the first `from` are not priced.
- The monitor prices energy as it is used. City Power counts the blocks against kWh *bought* in the month, so your token cost depends on when you buy; only what passes through the inverter is counted.

### Discord webhook
Server Settings -> Integrations -> Webhooks -> New Webhook -> Copy Webhook URL. Uncomment and set `webhook_url` under `[discord]` (it is commented out in the example, so Discord is off until you do), or set the `SUNSYNK_DISCORD_WEBHOOK` environment variable instead (for example with `systemctl edit sunsynk-monitor`). The URL is a secret, hence the 0640 config.

### Alerts
Alerts go to the Discord webhook. Thresholds and times live under `[alerts]` in the config (all keys are in `deploy/config.example.toml`).

- Grid lost / restored (debounced by `grid_debounce_s`). The restored message is sent about a minute after the grid comes back and summarises the outage from the stored 30 s samples: start and end, length, battery SoC at start and end, home load (average, peak, lowest, kWh) and how much came from the battery and from solar. Peaks are 30 s averages, so short spikes read lower.
- After a restart, the grid state found is reported if it changed or an outage was open: "🔁 System restarted – power outage detected" or "🔁 System restarted – power restored detected". It may repeat an earlier message; it is sent so that no one is left with a stale state. If the restore happened while the monitor was offline, the message says when it was last running and that the exact time is unknown.
- Battery SoC crossing each of `soc_thresholds`, and recovery above them (`soc_notify_recovery`, `soc_hysteresis`).
- Inverter faults (`faults`).
- Comms lost / restored when no reading arrives for `comms_lost_after_s`.
- Backup runtime low: during an outage, once, when the estimated runtime drops below `outage_runtime_min` minutes (`outage_runtime`). Needs a known battery size (`battery_kwh`, or the estimate once there is enough history).
- Evening backup check: at `evening_check_at`, if the battery could not carry a typical night to sunrise (`evening_check`).
- Daily summary: at `daily_summary_at`, yesterday's solar, home and grid energy, cost and saving (with a `[[tariff]]`), lowest SoC and outages (`daily_summary`).

Set `[system] battery_kwh` so the alerts and the web UI use the same battery capacity; without it the alerts fall back to an estimate from the last 8 days of data, refreshed at start-up and at the evening check.

To check that the webhook works, send one test message:
```
sudo sunsynk-monitor --config /etc/sunsynk-monitor/config.toml test-alert
```
(sudo because the config is `root:sunsynk` 0640.)

## Run
```
sudo systemctl enable --now sunsynk-monitor
journalctl -u sunsynk-monitor -f
```
Dashboard: `http://<host>:8080`. There is no built-in authentication. For remote access use Tailscale and reach the host over your tailnet; do not expose the port to the internet.

## Install on a phone
The dashboard is an installable web app (PWA). Phones only install it from an HTTPS address, so put it behind HTTPS first: for example a reverse proxy, or a private network such as NetBird or Tailscale that provides HTTPS. Then:
- **Android (Chrome):** open the dashboard, then menu → *Install app* (or *Add to Home screen*).
- **iPhone (Safari):** Share → *Add to Home Screen*.

It opens full screen like an app. It always shows live data (nothing is cached), and shows a "Can't reach the monitor" page when the monitor is offline or out of reach.

## Probe
```
sunsynk-monitor --config /etc/sunsynk-monitor/config.toml probe
```
Reads the inverter once and prints values; compare with the inverter screen (checklist in docs/hardware.md).

## Troubleshooting
- Permission denied on the port: the user must be in `dialout` (`id sunsynk`); check `ls -l /dev/sunsynk`.
- Timeouts or no reply: check wiring, swap A/B, confirm `slave_id` and `baud`, consider the 120 ohm terminator.
- RS-485 not working / driver not loaded: `modinfo -n ti_usb_3410_5052` must point at `updates/dkms/`; check `dkms status` and `dmesg`.
- `/dev/sunsynk` missing: `sudo udevadm trigger`, replug the adapter.

## Uninstall
`sudo make uninstall` removes the binary, unit and udev rule, but keeps `/etc/sunsynk-monitor` and `/var/lib/sunsynk-monitor`.

## Licence
MIT, see [LICENSE](LICENSE). Exception: the patched kernel driver in [deploy/uport1150-rs485/](deploy/uport1150-rs485/) is GPL-2.0-or-later, like the Linux driver it is based on (see its [COPYING](deploy/uport1150-rs485/COPYING)).

## Disclaimer
- **Not affiliated.** This is an independent hobby project. It is not made, endorsed or supported by Sunsynk, Deye, Moxa or Discord. Product names are trademarks of their owners and are used only to say what this works with.
- **No warranty.** It is provided "as is", without warranty of any kind (see [LICENSE](LICENSE)). You use it at your own risk.
- **Read-only.** The monitor only reads the inverter's registers; it never writes settings. Changes to the inverter are yours to make on its screen or app.
- **Electrical safety.** Wiring to the inverter's RS-485 port is low voltage, but the inverter and battery are not. Follow the manufacturer's manual, and use a qualified installer for anything beyond plugging into the communication port. Connecting the wrong pins can damage equipment and may affect your warranty.
- **Estimates, not guarantees.** Runtime, night planner, sizing, cost and outage figures are estimates from 30 s averages and whole-percent SoC. Don't rely on them, or on the alerts, for anything safety-critical such as medical equipment. Alerts depend on the monitor, the network and Discord all working.
- **Your data stays local.** Readings are stored in a local SQLite database. Nothing is sent anywhere except the Discord messages you configure.

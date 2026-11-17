# Sunsynk Monitor

A Rust service with a Svelte dashboard that polls a Sunsynk inverter over Modbus RTU (RS-485 via a Moxa UPort 1150), stores samples in SQLite, serves a web dashboard, and sends Discord alerts (grid loss, low SOC, faults, comms lost).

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

## Run
```
sudo systemctl enable --now sunsynk-monitor
journalctl -u sunsynk-monitor -f
```
Dashboard: `http://<host>:8080`. There is no built-in authentication. For remote access use Tailscale and reach the host over your tailnet; do not expose the port to the internet.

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

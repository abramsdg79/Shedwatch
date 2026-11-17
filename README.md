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
Once installed, `./deploy/update.sh` (as your normal user) runs the tests, builds, installs with sudo, restarts the service and checks it is serving again. Config and database are kept. `--skip-tests` skips the tests; `--pull` does `git pull --ff-only` first.

## Configure
Edit `/etc/sunsynk-monitor/config.toml` (example: `deploy/config.example.toml`). Set `slave_id`, `baud` and the alert thresholds as needed.

### System size
The `[system]` section describes the inverter, battery and panels for the Energy panel (click any Today tile): daily history, an "is it big enough?" check and a night battery planner. Set `battery_kwh` to the usable battery size; until then it is estimated from discharges once there is enough to go on.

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

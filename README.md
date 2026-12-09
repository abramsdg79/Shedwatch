# Shedwatch

**Power-outage and battery monitor for Sunsynk inverters** (Deye inverters share the register map and should work too, but are untested).

A Rust service with a Svelte dashboard that polls the inverter over Modbus RTU (RS-485 via a Moxa UPort 1150), stores samples in SQLite, serves a web dashboard you can install on your phone, and sends Discord alerts (grid loss and restore with an outage summary, low SoC, faults, comms lost, backup runtime, daily summary).

Created by [abramsdg79](https://github.com/abramsdg79) · [MIT licence](LICENSE) · [disclaimer](#disclaimer)

![Live tab: power flow between solar, grid, battery and home, today's totals, prepaid meter, backup runtime, timeline with a battery chart, and events](docs/screenshots/live.png)

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/battery.png" alt="Battery tab: backup runtime, runtime by load, night battery planner and grid outage report"></td>
    <td width="50%"><img src="docs/screenshots/inverter.png" alt="Inverter tab: your system, health, grid quality, system mode time slots and settings history"></td>
  </tr>
  <tr>
    <td align="center"><b>Battery</b>: runtime, night planner, outages</td>
    <td align="center"><b>Inverter</b>: your system, health, system mode</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/energy.png" alt="Energy tab: daily balance, is the system big enough, cost, prepaid meter, solar strings and when the home uses power"></td>
    <td width="50%"><img src="docs/screenshots/settings.png" alt="Settings tab: access, system details, Discord, alerts, tariff, prepaid meter and devices"></td>
  </tr>
  <tr>
    <td align="center"><b>Energy</b>: daily balance, sizing, cost, prepaid meter, solar strings</td>
    <td align="center"><b>Settings</b>: system, Discord, alerts, tariff, prepaid meter</td>
  </tr>
</table>

<sub>Screenshots are indicative: they show real history from a home system, with the live readings and today's totals from the built-in simulator, and the name and location changed.</sub>

The dashboard also installs as an app on Android and iPhone (see [Install on a phone](#install-on-a-phone)).

## Why "Shedwatch"?
In South Africa, **load shedding** is what the power utility, Eskom, calls the rotating power cuts it imposes when there isn't enough generating capacity to meet demand: areas take turns going without power for a few hours at a time, on published schedules, in "stages" of how much load is cut. It began in 2007–2008 and became a regular part of life, worst in 2022–2023, when cuts of several hours a day were common. On top of that come local outages from failing municipal networks, cable theft and storms, which arrive with no schedule at all.

That is why so many South African homes now have an inverter, a battery and solar panels, and why the questions this project answers matter: is the power off right now, how long will the battery last, did it make it through the night, and what did the last outage cost. Shedwatch keeps watch over the shedding, so you don't have to.

It works the same anywhere the grid goes down. The South African touches are the example tariff (City Power, Johannesburg), costs shown in rand, and the grid voltage limits for sags and swells (230 V ± 10%, from the NRS 048 standard).

## Features
- **Live**: power flow, today's totals, backup runtime at the current draw and at a typical night, a timeline of solar, home and grid power with a battery chart below it (charging, discharging and SoC), and the event log.
- **Energy**: daily energy balance, "is the system big enough?" for inverter, battery and solar, prepaid cost and savings, solar string comparison, when the home uses power.
- **Battery**: runtime by load, a night battery planner (what SoC lasts to sunrise), and a grid outage report.
- **Inverter**: your system (inverters, batteries, solar strings, install dates and warranties), temperatures, grid voltage and frequency (sags and swells), the System Mode time slots, and a history of settings changes. Read-only.
- **Prepaid meter**: log meter readings and top-ups (with an optional photo as evidence), see an estimate of the kWh left with a range, how long it lasts, and get Discord warnings before it runs low. See [Prepaid meter](#prepaid-meter) below.
- **Settings**: describe your system and set up Discord, alerts and the tariff in the app, behind an admin password. An optional second, shared User password locks the dashboard so it can only be viewed after a login.
- **ESP32 devices** (early): manage ESP32 and ESP32-S3 boards on your Wi-Fi and update their firmware from the app. They don't read the inverter yet, and have no live page yet. See [ESP32 devices](#esp32-devices-early) below.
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
Install creates the `shedwatch` user (in `dialout`), copies the binary, systemd unit and udev rule (giving `/dev/inverter`), and installs `/etc/shedwatch/config.toml` (mode 0640, root:shedwatch) only if it does not already exist.

### Updating
Once installed, `./deploy/update.sh` (as your normal user) runs the tests, builds, then with sudo stops the service, backs up the database, installs, starts the service again and checks it is serving (`/api/ping`). Config and database are kept. `--skip-tests` skips the tests; `--pull` does `git pull --ff-only` first.

**Upgrading from "sunsynk-monitor"** (the name before Shedwatch): the first `./deploy/update.sh` after the rename moves the install over by itself (`deploy/migrate-from-sunsynk-monitor.sh`). It stops and removes the old service, copies `/etc/sunsynk-monitor/config.toml` to `/etc/shedwatch/config.toml` (pointing it at the new database path and `/dev/inverter`), backs up the database and moves it to `/var/lib/shedwatch/shedwatch.db`, then installs and starts `shedwatch`. The old config folder and database backups are kept. The old `SUNSYNK_*` environment variables still work.

### Upgrading
The database schema is migrated on the first start of a newer build, and the migration is one-way: an older build refuses a database at a newer schema (schema 2 adds the settings history and the grid min/max columns; schema 3 the settings saved in the app, the admin password and sessions; schema 4 adds roles to the passwords and sessions, so an Admin and a User login are kept apart; schema 5 adds the ESP32 devices and their tokens; schemas 6 and 7 the build of each device's last confirmed update; schema 8 the prepaid meter entries, vouchers and settings). So before installing, `update.sh` copies the database, and its `-wal`/`-shm` files if present, next to it as `shedwatch.db.bak-<rev>-<YYYYmmdd-HHMMSS>` (`shedwatch.db-wal.bak-…`, `shedwatch.db-shm.bak-…`), where `<rev>` is the build being installed. It reads the path from `[storage] path` in the config; set `SHEDWATCH_DB` to override it. It keeps the 5 newest backups (each with its `-wal`/`-shm`) and deletes older ones. Uploaded ESP32 firmware (the `firmware` folder beside the database) is not in these backups, and neither are the meter photos (the `meter-photos` folder beside the database).

To roll back:
1. `sudo systemctl stop shedwatch`
2. Restore the backup from before the upgrade, removing the current `-wal`/`-shm` files first so they are not replayed onto it:
   ```
   cd /var/lib/shedwatch
   sudo rm -f shedwatch.db-wal shedwatch.db-shm
   sudo cp -p shedwatch.db.bak-<rev>-<stamp> shedwatch.db
   # and, if they were backed up:
   sudo cp -p shedwatch.db-wal.bak-<rev>-<stamp> shedwatch.db-wal
   sudo cp -p shedwatch.db-shm.bak-<rev>-<stamp> shedwatch.db-shm
   ```
   Samples recorded since the upgrade are lost, and so are ESP32 devices added since (their tokens are still needed to add them again).
3. Check out the older build, `make build`, `sudo make install`, then `sudo systemctl start shedwatch`.

This works between Shedwatch builds. Going back to a build from before the rename (`sunsynk-monitor`) is not supported this way: it installs a different service and paths.

## Configure
Edit `/etc/shedwatch/config.toml` (example: `deploy/config.example.toml`) for the connection: serial port, `slave_id`, `baud`. Everything else can be set there or in the app's **Settings** tab (below).

### Settings tab
The Settings tab edits the system description, the Discord webhook, the alerts and the tariff.
- **Admin password.** The first time you open it, you choose an admin password (at least 8 characters) and enter a one-time **setup code** that the monitor writes to its log (`sudo journalctl -u shedwatch | grep 'setup code'`), so only someone with access to the machine can claim it. After that, changing settings needs an Admin login. Forgot it? Run `sudo -u shedwatch shedwatch reset-password` on the monitor (as the service user, not root) and set a new one in the app. This removes only the Admin password, keeps the User password, and logs every device out.
- **User password (optional).** In **Access** you can set one shared User password (at least 8 characters, and different from the Admin password). A User can view the dashboard but not change settings; an Admin can do both. Both logins last 30 days from the moment you log in.
  - With no User password, viewing the dashboard stays open to anyone who can reach it, as before.
  - With one, every page's data needs a login, and phones and the installed app show a login screen first. The static files and the app install stay public.
  - Access has **Set / Change User password** (changing it logs out all User devices), **Log out all User devices**, and **Remove User password** (viewing is open again).
  - A User still sees the Settings tab, with a form to log in as Admin and a Log out button.
- **Wrong passwords.** When the monitor knows the visitor's real address, 5 wrong passwords in 15 minutes lock that device out for 15 minutes. See "Behind a reverse proxy" below for when it does not.
- **Where settings live.** A section saved in the app is stored in the database and replaces that whole section of the config file (the file is read-only to the service). Each section shows whether it comes from the config file or the app, and "Reset to config file" goes back to the file. The serial port, polling, web address and database path stay file-only.
- **Applying.** Saving restarts the monitor (about 10 s, via systemd's `Restart=always`) and the page reloads when it is back. Saving during an outage sends the "System restarted" notice again. If you run it some other way (not under systemd), saving stops it and you start it again yourself.
- **The webhook is never shown** once saved, only "configured"; you can replace it, turn alerts off, or send a test message. A webhook set by the `SHEDWATCH_DISCORD_WEBHOOK` environment variable wins and can't be changed in the app.

### Behind a reverse proxy
If you reach the monitor through a reverse proxy, list the proxy under `[http]` in the config file (this setting is file-only, not in the app):
```
[http]
trusted_proxies = ["192.0.2.10"]
```
Entries are addresses or CIDR ranges. List a proxy only if it appends the real client address to `X-Forwarded-For` (or never forwards that header at all). A proxy that passes on a header the visitor sent, unchanged, lets every visitor choose their own address, so don't list it. Prefer the proxy's single address to a range: anyone at an address inside a trusted range can forge client addresses.

For a request that comes from a trusted proxy, the client address is the rightmost entry in `X-Forwarded-For` that is not itself a trusted proxy. The header's contents are never believed from any other address. Which mode you get:
- **Real client address known** (a trusted proxy sent it): 5 wrong passwords lock that one device out for 15 minutes. IPv6 visitors are counted by their /64 network, since one device can change addresses within it.
- **Not known**: everyone coming through the proxy counts as one visitor, so wrong passwords make the next attempt wait, up to 5 s, and never lock anyone out. About one guess every 5 s still gets through, so use long passwords. This happens when the trusted proxy sends no usable `X-Forwarded-For`, and also when requests carrying `X-Forwarded-For` arrive from an address that is *not* in `trusted_proxies` (an unconfigured proxy): the monitor logs a warning once, suggesting you add it.
- **Always:** every wrong password, from anyone, also adds to a short shared wait (up to 5 s, never a lockout), so changing addresses doesn't let anyone guess faster than about once every 5 s.

A proxy that is not listed *and* sends no `X-Forwarded-For` looks like a single visitor at the proxy's address: 5 wrong passwords would lock everyone behind it out for 15 minutes. List it.

### System
The `[system]` section describes the installation: a `name` for the header, and `[[system.inverter]]`, `[[system.battery]]` and `[[system.solar]]` blocks with make, model, size, install date and warranty end (see the example config). The Inverter tab shows them on a System card, with how long each warranty has left. The totals (`inverter_w`, `battery_kwh`, `pv_kwp`) are worked out from these parts unless you set them; set `battery_kwh` when the usable capacity is less than the label. The dashboard has five tabs: Live, Energy, Battery, Inverter and Settings. Clicking a Today tile on Live opens the Energy tab on that figure: daily history, an "is it big enough?" check, solar strings and the load heatmap, plus the cost card when a `[[tariff]]` is set (below). The Battery tab has the backup runtime, the night battery planner and the grid outage report; the Inverter tab has the health panel (with the inverter's clock), the system mode and time-of-use slots, and the settings history. Set `battery_kwh` to the usable battery size; until then it is estimated from discharges once there is enough to go on.

### Morning forecast
Set `location = "Suburb, Province"` under `[system]` (or Settings, System, Location) and the daily Discord summary gains a "Today" block: the weather, the solar kWh to expect, and whether and roughly when the battery should fill. The Live tab shows the same weather and "Solar today ≈ … kWh (est.)" at the bottom of the power-flow panel, refreshed every 30 minutes. The solar figure is an estimate from a weather forecast, calibrated against your own recorded solar over the last 14 days; until there is enough history it uses a rough rule of thumb from `pv_kwp` and says so. The location is looked up by name and sent to [Open-Meteo](https://open-meteo.com) (free, no API key); latitude and longitude can be set or corrected by hand. It is not shown on the dashboard's public pages, in events or in Discord messages. If the internet is down the summary still goes out, with "Today: forecast unavailable".

### Tariff
Add a `[[tariff]]` section (there is a commented example at the end of `deploy/config.example.toml`) to see the Energy tab's cost card in rand, and what the night planner's battery use is worth. Without one the card shows kWh only.

- `blocks` are the prepaid blocks per calendar month: `[kWh in this block, R/kWh]`, cheapest first. Each day's grid import is priced through them in date order, so the block reached carries across the month and starts again on the 1st. The last block's size is ignored (it has no limit).
- `vat` is added to every amount (`0.15`, the default); set `0` if your figures already include VAT. `fixed_monthly` (prorated by days) and `fixed_daily` are shown separately and never counted in "saved", since you pay them either way.
- `from` is the local date the tariff applies from; each day uses the latest tariff whose `from` is on or before it. City Power changes its rates each July, so when they do, add a second `[[tariff]]` with `from = "YYYY-07-01"` and the new figures, and keep the old one so earlier days stay priced at the old rates. Days before the first `from` are not priced.
- The monitor prices energy as it is used. City Power counts the blocks against kWh *bought* in the month, so your token cost depends on when you buy; only what passes through the inverter is counted.

### Prepaid meter
Log what your prepaid meter shows and Shedwatch estimates how many kWh are left, so you can top up before it cuts off. Readings, top-ups and vouchers can be logged by anyone who can view the dashboard; editing or deleting an entry needs an Admin login.

- **The estimate.** It starts from the last reading or top-up that has a balance and subtracts the grid import the inverter has counted since. Gaps in the data (the monitor was off, or comms were lost) are filled from typical use, and they only widen the low side of the range. The meter and the inverter rarely agree exactly, so the meter / inverter factor is learned from your checks, and it never lowers the estimate.
- **The floor.** The balance below which you want to have topped up. By default it is 3 times the worst daily home use of the last 30 days, rounded up to the next 5 kWh (for example 100 kWh); you can set your own in Settings.
- **Discord alerts.** A first warning when typical use would reach the floor in 7 days, sent at the daily summary time. Daily reminders once the worst case says 3 days. A message straight away if the estimate drops below the floor, then daily while it stays below (this also works before there is enough history to forecast, if you have set a floor; without one, a daily notice says it can't forecast yet). With no meter reading for 30 days (or none yet), a daily notice asks for one, and the panel shows the same prompt. The 7 and 3 day values are set in **Settings, Prepaid meter** (Admin) and apply without a restart.
- **Limits.** Entries older than 365 days are refused, and the estimate only looks back 120 days. A save sent twice (for example, retried after the network held it up) is stored once: an entry with the same kind, time and numbers, or a voucher with the same time, amounts, kWh and token, is not stored again. A save with no answer after 20 seconds says so, as it may still arrive.
- **Photos.** A photo or screenshot of the meter or a voucher is evidence only: you type the number yourself. Photos are stored in the `meter-photos` folder beside the database, are never sent anywhere, and are not in the database backups made by `update.sh`. A photo that is not attached to an entry is removed after 24 hours.

### Discord webhook
Server Settings -> Integrations -> Webhooks -> New Webhook -> Copy Webhook URL. Uncomment and set `webhook_url` under `[discord]` (it is commented out in the example, so Discord is off until you do), or set the `SHEDWATCH_DISCORD_WEBHOOK` environment variable instead (for example with `systemctl edit shedwatch`), or set it in the Settings tab. The URL is a secret, hence the 0640 config.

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
sudo shedwatch --config /etc/shedwatch/config.toml test-alert
```
(sudo because the config is `root:shedwatch` 0640.) This uses the webhook from the config file or environment; for one saved in the app, use **Send test** in the Settings tab.

## Run
```
sudo systemctl enable --now shedwatch
journalctl -u shedwatch -f
```
Dashboard: `http://<host>:8080`. Viewing needs no login unless you set a User password; changing settings always needs the Admin password. For remote access use a private network such as NetBird or Tailscale. Expose it to the internet only through an HTTPS reverse proxy, with a User password set and the proxy listed in `trusted_proxies` (see "Behind a reverse proxy"); never expose the port directly.

## Install on a phone
The dashboard is an installable web app (PWA). Phones only install it from an HTTPS address, so put it behind HTTPS first: for example a reverse proxy, or a private network such as NetBird or Tailscale that provides HTTPS. Then:
- **Android (Chrome):** open the dashboard, then menu → *Install app* (or *Add to Home screen*).
- **iPhone (Safari):** Share → *Add to Home Screen*.

It opens full screen like an app. It always shows live data (nothing is cached), and shows a "Can't reach the monitor" page when the monitor is offline or out of reach. If a User password is set, the app shows a login screen first: log in once per phone, then again every 30 days.

## Probe
```
shedwatch --config /etc/shedwatch/config.toml probe
```
Reads the inverter once and prints values; compare with the inverter screen (checklist in docs/hardware.md).

## Troubleshooting
- Permission denied on the port: the user must be in `dialout` (`id shedwatch`); check `ls -l /dev/inverter`.
- Timeouts or no reply: check wiring, swap A/B, confirm `slave_id` and `baud`, consider the 120 ohm terminator.
- RS-485 not working / driver not loaded: `modinfo -n ti_usb_3410_5052` must point at `updates/dkms/`; check `dkms status` and `dmesg`.
- `/dev/inverter` missing: `sudo udevadm trigger`, replug the adapter.

## Uninstall
`sudo make uninstall` removes the binary, unit and udev rule, but keeps `/etc/shedwatch` and `/var/lib/shedwatch`.

## ESP32 devices (early)
The aim is to read inverters over Wi-Fi, through small ESP32 or ESP32-S3 boards placed near them, instead of needing the Shedwatch machine wired to the inverter. The first phase is built: a platform for flashing the boards once over USB and then looking after them from Shedwatch. **The boards don't read an inverter yet**, so the wired RS-485 connection is still how Shedwatch gets its data.

Setup, updates, recovery and security limits are in [docs/esp32.md](docs/esp32.md).

### What works now
- **Flash once over USB.** A command-line tool (`shedwatch-esp32`) flashes the board, asks for the Wi-Fi details and shows the device's IP address and token.
- **Manage it in Settings → Devices** (Admin only). Add one or more boards by address and token, and see which are online, their firmware version and their signal.
- **Update over Wi-Fi.** Upload a firmware file to Shedwatch and send it to a board. Each update runs on trial first, and the old firmware comes back by itself if the new one crashes, can't join the Wi-Fi or can't be updated again.
- **Signed at both ends.** Boards only accept updates signed with the key they were flashed with. The token signs requests and replies and is never sent over the network. Traffic is not encrypted, so keep boards on a private network.
- **Your own builds.** The firmware (ESP-IDF, in C) and the tools are in [firmware/](firmware/). Building with Docker makes your own signing key for each chip.

### Where it stands
- **Supported:** the classic ESP32 and the ESP32-S3 (quad flash), each with at least 4 MB of flash. Other chips aren't supported. On boards with 8 MB or more you choose a storage layout when flashing: room for about 1.4, 8 or 21 days of readings later. Nothing is stored there yet.
- **Tested:** flashing, updates and going back, deliberately broken firmware, refused and interrupted updates, power cuts and Wi-Fi problems, on real boards of both kinds. The classic got a smaller set with this version than the S3. Details, and what hasn't been tested: [docs/esp32.md](docs/esp32.md#what-has-been-tested).
- **Main gaps:** the classic's `8mb` and `16mb` layouts were only tried in an emulator. Shedwatch was tried with the S3 only through a Windows test build, not in Docker or on Linux. Flashing was only done from Windows.
- **No release yet:** there is no ready-made firmware to download, so for now you build it yourself. A release will have two ZIPs, one per chip, each with its own signing key.

### What is next
Plans, none of it built yet, in this order:
1. **Simulated readings** on the board, sent to Shedwatch over the API. These can be built and tested before the Modbus parts are in hand.
2. **An optional local live page** on the board: read-only, not secured and off by default, chosen when flashing or updating. It will be on a different port from the API, so a tunnel can expose only the API. It is intended to work on 4 MB boards too, which is not yet proven.
3. **Logging and catch-up:** the board keeps readings while Shedwatch can't reach it, and Shedwatch collects them afterwards. Flash space is set aside for this, as the storage layouts above.
4. **Reading the inverter** by Modbus over RS-485. Shedwatch still decodes the raw registers; the board decodes about 10 values for its own page only.

Then Shedwatch hosted elsewhere, for example in the cloud, reaching the boards over a private network such as NetBird or a tunnel.

Separate from that order, a **first release** (firmware to download and flash without Docker) needs the release keys and a walk-through of the instructions by a newcomer.

Monitoring several inverters from one Shedwatch is also wanted, but not yet designed. There are no dates: it depends on time, components and other systems to test with.

## Licence
MIT, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Exception: the patched kernel driver in [deploy/uport1150-rs485/](deploy/uport1150-rs485/) is GPL-2.0-or-later, like the Linux driver it is based on (see its [COPYING](deploy/uport1150-rs485/COPYING)).

## Disclaimer
- **Not affiliated.** This is an independent hobby project. It is not made, endorsed or supported by Sunsynk, Deye, Moxa or Discord. Product names are trademarks of their owners and are used only to say what this works with.
- **No warranty.** It is provided "as is", without warranty of any kind (see [LICENSE](LICENSE)). You use it at your own risk.
- **Read-only.** The monitor only reads the inverter's registers; it never writes settings. Changes to the inverter are yours to make on its screen or app.
- **Electrical safety.** Wiring to the inverter's RS-485 port is low voltage, but the inverter and battery are not. Follow the manufacturer's manual, and use a qualified installer for anything beyond plugging into the communication port. Connecting the wrong pins can damage equipment and may affect your warranty.
- **Estimates, not guarantees.** Runtime, night planner, sizing, cost and outage figures are estimates from 30 s averages and whole-percent SoC. Don't rely on them, or on the alerts, for anything safety-critical such as medical equipment. Alerts depend on the monitor, the network and Discord all working.
- **Your data stays local.** Readings are stored in a local SQLite database. Nothing is sent anywhere except the Discord messages you configure and, if you set a location for the morning forecast, that location to [Open-Meteo](https://open-meteo.com) to fetch the weather.

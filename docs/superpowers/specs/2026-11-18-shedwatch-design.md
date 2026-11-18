# Shedwatch: rename, system details, in-app settings — design

## Intent

The project is going open source. "Sunsynk" is a brand and may be a trademark
problem, so the project becomes **Shedwatch** (WIPO, crates.io, npm and GitHub
checked by the user / us: free). Users should be able to describe their
installation (inverters, batteries, solar, install dates, warranties) and see
it in the app, and set things up in the app (system, Discord, alerts, tariff)
instead of only in the TOML file.

## Goals / non-goals / anti-goals

- Goals: one consistent name everywhere it is ours; a System card; a Settings
  tab that edits system, Discord, alerts and tariff; the live install migrates
  with no data loss.
- Non-goals: editing serial/poll/http/storage in the app (start-up settings,
  file only); multiple users or roles; live reconfiguration without a restart.
- Anti-goals: anyone on the LAN able to change settings or read the webhook;
  losing the database or config during the rename; the NetBird domain in the
  repo.

## Part A — rename

| Old | New |
|---|---|
| crate/binary `sunsynk-monitor` / lib `sunsynk_monitor` | `shedwatch` |
| service `sunsynk-monitor.service`, user `sunsynk` | `shedwatch.service`, user `shedwatch` |
| `/etc/sunsynk-monitor/config.toml` | `/etc/shedwatch/config.toml` |
| `/var/lib/sunsynk-monitor/sunsynk.db` | `/var/lib/shedwatch/shedwatch.db` |
| udev `99-sunsynk.rules`, `/dev/sunsynk` | `99-shedwatch.rules`, `/dev/inverter` |
| `SUNSYNK_DISCORD_WEBHOOK`, `SUNSYNK_DB`, `SUNSYNK_CONFIG`, `SUNSYNK_URL` | `SHEDWATCH_*` (old names still read as fallback) |
| app/page/manifest name "Sunsynk Monitor" / "Sunsynk" | "Shedwatch" |

"Sunsynk" stays where it states compatibility (registers, README "works with
Sunsynk and Deye inverters", disclaimer).

Migration: `deploy/migrate-from-sunsynk-monitor.sh`, run by `update.sh` when
the old unit exists. It stops and disables the old service, backs up the DB,
copies the config to `/etc/shedwatch/` (rewriting the DB path and
`/dev/sunsynk`), moves the DB (+ -wal/-shm) to `/var/lib/shedwatch/`, chowns to
`shedwatch`, removes the old unit, binary and udev rule, and leaves the old
config dir and DB backups in place. It takes a `ROOT` prefix so it can be
tested in a temp directory. The GitHub repo is renamed by the user (Settings),
then the local remote is updated.

## Part B — system details

`[system]` gains:

```toml
name = "Home"                       # header + System card; default "Shedwatch"
[[system.inverter]]  make, model, rated_kw, count = 1, installed, warranty_until
[[system.battery]]   make, model, kwh, count = 1, installed, warranty_until
[[system.solar]]     name, panels, panel_w, facing, installed, warranty_until
```

All fields optional; dates "YYYY-MM-DD". Totals are derived when the plain
field is not set: `battery_kwh` = Σ count×kwh, `pv_kwp` = Σ panels×panel_w/1000,
`inverter_w` = Σ count×rated_kw×1000 (else 5000). Explicit `battery_kwh` /
`pv_kwp` / `inverter_w` win (usable capacity can be below the label). Existing
configs keep working.

`GET /api/info` → `{ name, version, system }` (resolved). The header shows the
name; the Inverter tab gets a **System** card listing inverters, batteries
(with total), solar strings (with total kWp), install dates and warranties:
"until 2031-05-01 · 4 y 5 m left", amber under 6 months, red when expired.
Hidden when nothing is described.

## Part C — settings in the app

- **Storage:** the service cannot write `/etc` (ProtectSystem=strict; root
  owned), by design. Sections saved in the app are stored in the database
  (`app_config(section, data JSON, updated_ms)`) and replace that section of
  the file at start-up. Sections: `system`, `discord`, `alerts`, `tariff`.
  "Reset to config file" deletes the row. The environment webhook variable
  still wins over both; the page says so.
- **Applying:** saving (or resetting) validates with the same rules as the file
  and then restarts the monitor (graceful shutdown, exit 0; systemd's
  `Restart=always` starts it again with the new settings, ~10 s). The page
  waits for it to come back and reloads.
- **Security:**
  - Admin password, set in the app the first time Settings is opened (no
    password yet → "create a password"); minimum 8 characters; stored as an
    Argon2 hash (`admin` table).
  - Login gives an HttpOnly, SameSite=Strict cookie (random 32-byte token,
    stored as SHA-256 in `sessions`, 30 days).
  - Every config/auth write must carry `Content-Type: application/json` and a
    custom `X-Shedwatch: 1` header (cross-site requests can't, without CORS,
    which is not enabled), so no CSRF.
  - Failed logins: after 5 failures in 15 min, logins are refused for 15 min.
  - The webhook is never returned: `{ configured, source }` only. Writes take
    a new URL or `null` to clear. "Send test" uses the stored or typed URL.
  - Forgotten password: `shedwatch reset-password` on the machine (as the
    service user) removes the password and sessions.
  - Viewing data stays open as now; only Settings needs the login.
- **UI:** a fourth-plus tab "Settings" (gear). Sections System, Discord,
  Alerts, Tariff, each with Save and (when set in the app) "Reset to config
  file", and a badge "from config file" / "set in the app". System has list
  editors for inverters, batteries and solar strings with install and warranty
  dates. A read-only block shows the file-only settings.
- Restart while grid is down sends the existing restart notice; accepted.

## Left to the builder

Component layout and styling (match the existing panels); exact validation
messages; how the restart is signalled internally.

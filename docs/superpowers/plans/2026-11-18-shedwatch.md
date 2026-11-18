# Shedwatch Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rename to Shedwatch, add system details with a System card, and add an authenticated in-app Settings tab.

**Architecture:** Rename is mechanical plus a tested migration script. System details extend `SystemConfig` with derived totals and a `/api/info` endpoint. Settings are DB-stored section overrides applied at start-up; writes are behind an Argon2 admin password + session cookie, and trigger a graceful restart.

**Tech Stack:** Rust (axum, rusqlite, argon2, sha2), Svelte 5, vitest. Tests: `cargo test`, `cd web && npm test && npm run check`.

**Spec:** `docs/superpowers/specs/2026-11-18-shedwatch-design.md`

## Global Constraints

- Never put the user's NetBird domain in any file.
- Keep "Sunsynk" only where it states compatibility.
- Old `SUNSYNK_*` env names keep working as fallbacks.
- Webhook never returned by any API.
- Writes require `Content-Type: application/json` and `X-Shedwatch: 1`.

## Review Focus

- Migration on the live box: DB and config moved, old service gone, new one starts (Task 2 script test).
- A user who never opens Settings: behaviour identical to the file (Task 5 test `no_overrides_keeps_file`).
- Login brute force / lockout (Task 6 test).
- Bad values saved in the app must not stop the monitor starting (Task 5: invalid stored section is ignored with a warning).
- Env webhook set + UI webhook: env wins and the page says so (Task 5/6 test).

---

### Task 1: Rename code and assets
Files: Cargo.toml, src/**, tests/**, web (index.html, manifest, App.svelte header default, PLACEHOLDER), deploy/* (unit, udev, Makefile, update.sh, config example), README, docs/hardware.md, deploy/uport1150-rs485/README.md.
- [ ] Rename crate/bin to `shedwatch`, paths/user/service/udev per spec table; env var fallbacks via a helper `env_var(new, old)` in config.rs with a test.
- [ ] `cargo test`, `npm test`, `npm run check` pass. Commit `refactor: rename to Shedwatch`.

### Task 2: Migration script
Files: Create `deploy/migrate-from-sunsynk-monitor.sh`; modify `deploy/update.sh`; test `deploy/test-migrate.sh`.
- [ ] Script with `ROOT` prefix and `DRY_SYSTEMCTL=1` for tests; idempotent; never overwrites an existing new config or DB.
- [ ] Test script builds a fake tree in a temp dir, runs it, asserts files moved and paths rewritten, runs it again (no-op).
- [ ] update.sh calls it when `/etc/systemd/system/sunsynk-monitor.service` exists, before install/start.
- [ ] Commit `feat: migrate an existing sunsynk-monitor install to shedwatch`.

### Task 3: System details in config
Files: src/config.rs (+tests).
- Produces: `Inverter{make,model,rated_kw,count,installed,warranty_until}`, `Battery{make,model,kwh,count,installed,warranty_until}`, `SolarString{name,panels,panel_w,facing,installed,warranty_until}` (all `Option` except `count` default 1), `SystemConfig{name: Option<String>, inverter: Vec<Inverter>, battery: Vec<Battery>, solar: Vec<SolarString>, ..}` and `SystemConfig::resolve(&mut self)`.
- [ ] Tests: `system_totals_derived_from_parts`, `explicit_totals_win`, `old_config_unchanged`, `dates_parse`.
- [ ] Commit `feat: describe inverters, batteries and solar in the config`.

### Task 4: /api/info, header name, System card
Files: src/web.rs (+test), web/src/lib/api.ts, types.ts, new `web/src/lib/system.ts` (+test), new `web/src/components/SystemCard.svelte`, App.svelte, InverterTab.svelte.
- [ ] Rust test `info_returns_name_and_system`. TS tests for `warrantyStatus(until, now)` → `{text, level: 'ok'|'soon'|'expired'}` and `hasDetails(system)`.
- [ ] Commit `feat: system card and configurable name`.

### Task 5: Config overrides in the DB
Files: src/store.rs (MIGRATION_3: app_config, admin, sessions), new `src/overrides.rs`, src/app.rs, src/main.rs (test-alert, reset-password).
- Produces: `Store::{get_overrides, put_override, delete_override}`, `overrides::apply(cfg: &mut Config, rows) -> Sources` (invalid rows skipped with warning), `Sources{system,discord,alerts,tariff: Source}` with `Source::{File, App, Env}`.
- [ ] Tests: `no_overrides_keeps_file`, `override_replaces_section`, `invalid_override_ignored`, `env_webhook_wins`, store round-trip, migration 3.
- [ ] Commit `feat: settings saved in the app override the config file`.

### Task 6: Auth and config API
Files: new `src/auth.rs`, src/web.rs, src/app.rs (restart signal), Cargo.toml (argon2, sha2, rand_core/getrandom).
- Endpoints per spec. Restart via `AppState.restart: mpsc::UnboundedSender<()>`; `app::run` treats it like shutdown.
- [ ] Tests: setup once only; login good/bad; lockout after 5; session cookie required for /api/config; missing X-Shedwatch → 403; GET /api/config never contains the webhook; PUT validates (bad tariff → 400) and signals restart; DELETE resets; discord test with explicit URL hits a mock server.
- [ ] Commit `feat: admin login and settings API`.

### Task 7: Settings tab UI
Files: web/src/lib/route.ts (tab), TabBar, new `web/src/tabs/SettingsTab.svelte`, components for sections, `web/src/lib/settingsApi.ts` (+tests for request building/validation helpers).
- [ ] Login/setup gate; System (name, list editors, numbers, dates), Discord (configured state, replace, clear, test), Alerts, Tariff; badges; reset; restart wait-and-reload.
- [ ] `npm test`, `npm run check`; Playwright smoke against a local sim server: set password, save system name, see header change after restart (manual run, no systemd: restart the process by hand in the smoke script).
- [ ] Commit `feat: settings tab`.

### Task 8: Docs
- [ ] README: Shedwatch name, System details, Settings tab, password reset, migration note. Commit.

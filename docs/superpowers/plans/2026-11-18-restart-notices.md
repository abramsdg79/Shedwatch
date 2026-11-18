# Restart Notices Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** At start-up, report a grid change that happened while the monitor was down (lost or restored) to Discord, marked "System restarted".

**Architecture:** The app reads the start-up facts from the store (open outage with its real start, last sample, restore seen in samples) and passes them to the alert engine. The engine decides the case once the first grid state has held for the debounce and emits a `grid_lost`/`grid_restored` with `data.restart = true` and a `text`. Restored notices go through the existing hold + summary; `enrich_restored` adapts the summary when the end time is unknown.

**Tech Stack:** Rust, rusqlite, serde_json, chrono. Tests: `cargo test`.

**Spec:** `docs/superpowers/specs/2026-11-18-outage-summary-design.md` (Addendum)

## Global Constraints

- Titles exactly: `🔁 System restarted – power outage detected`, `🔁 System restarted – power restored detected` (en dash).
- Open outage ignored if its start is more than 7 days before now.
- Notice fires when `debounce_elapsed(ts, first_reading_ts)` and the reading equals the confirmed state; dropped if a grid change is confirmed first.
- Restart events: `data.restart = true`; `data.start_ms` = real outage start.
- Restore time from samples = (ts of first grid-connected sample after the start − 30 s) × 1000.

## Review Focus

- Restart twice during one outage: the second restart still uses the original start (Task 2 test `open_outage_uses_data_start_ms`).
- Grid flickers in the first seconds after start-up: no wrong notice (Task 1 test `startup_flicker_still_announces_once`).
- Fresh database, grid down: notice says "Grid down at startup" (Task 1 test).
- Very old open outage in an existing DB: nothing sent (Task 2 test).
- Restart notice for a restore with no outage samples at all: still sent, with the base text (Task 3 test `restart_restore_without_samples_keeps_base_text`).

---

### Task 1: Engine start-up notice

**Files:** Modify `src/alerts.rs` (+ tests)

**Interfaces:**
- Produces: `pub struct Startup { pub last_sample_ms: Option<i64>, pub restored_at_ms: Option<i64> }` and `AlertEngine::with_startup(self, s: Startup) -> Self`. Uses the existing `with_open_outage` seed as "outage open".
- Produces: `pub fn local_when(ts_ms: i64, ref_ms: i64) -> String` — `HH:MM`, or `%-d %b %H:%M` when the local date differs from `ref_ms`'s.
- Event data:
  - lost notice: `{restart: true, start_ms, soc, load_w, text}` (+ `offline_from_ms` when known)
  - restored notice: `{restart: true, start_ms, end_ms, end_known, outage_s, back_by_ms, text}` (+ `offline_from_ms`). Known end: `end_ms = restored_at_ms`, `outage_s = (end_ms-start_ms)/1000`, text `Out {when(start)} → {when(end)} ({dur})`. Unknown: `end_ms = last_sample_ms.unwrap_or(first_ts)`, `outage_s = (first_ts-start_ms)/1000`, text `🕒 Out since … · back by … (monitor offline …–…, exact time unknown)` (offline part omitted without `last_sample_ms`).

- [ ] **Step 1: Failing tests** — `restart_open_outage_grid_down_announces_lost` (seed T0-3600 s, down 0..10 → one `GridLost`, exact title, `restart` true, `start_ms == T0-3_600_000`, text starts `Grid still down · out since`); `restart_no_outage_grid_down_announces_lost` (last_sample T0-600 s → text starts `Grid went down while the monitor was offline (after `); `restart_fresh_db_grid_down` (no last sample → `Grid down at startup ·`); `restart_open_outage_grid_up_unknown_end` (→ `GridRestored`, `end_known` false, text contains `exact time unknown`); `restart_open_outage_grid_up_known_end` (restored_at T0-1800 s → `end_ms`, `outage_s == 1800`); `restart_no_outage_grid_up_is_silent`; `startup_flicker_still_announces_once` (up,down,up… with seed → exactly one restored notice); `confirmed_change_before_notice_drops_it` (seed, up at 0, down 1..10 → only a normal `GridLost`, no restart flag); update `seed_ignored_when_grid_up_at_startup` to expect the restart notice first.
- [ ] **Step 2:** `cargo test --lib alerts::` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test --lib alerts::` — PASS.
- [ ] **Step 5:** Commit `feat: announce the grid state found at start-up`.

### Task 2: Start-up facts from the store

**Files:** Modify `src/store.rs`, `src/app.rs` (+ tests)

**Interfaces:**
- Produces: `Store::open_outage(&self) -> Result<Option<(i64, Value)>>` (latest `grid_lost` with no later `grid_restored`; ts_ms and data), `Store::last_sample(&self) -> Result<Option<Sample>>`, `Store::first_grid_up_sample_after(&self, ts_s: i64) -> Result<Option<i64>>`. Remove `last_open_grid_lost_ms` (replace its tests).
- `open_outage_state(store, now_ms) -> (Option<i64>, bool, Startup)`: start = `data.start_ms` else ts; None if start < now − 7 days; restored_at from `first_grid_up_sample_after(start_s)`.

- [ ] **Step 1: Failing tests** — `open_outage_ignores_samples_and_pairs_restore`, `open_outage_uses_data_start_ms`, `open_outage_state_ignores_week_old`, `open_outage_state_finds_restore_in_samples`, `last_sample_is_latest`; update `open_outage_state_seeds_runtime_fired`.
- [ ] **Step 2:** `cargo test --lib store:: app::` — FAIL.
- [ ] **Step 3:** Implement and wire `with_startup` in `start()`.
- [ ] **Step 4:** `cargo test` — PASS.
- [ ] **Step 5:** Commit `feat: read the start-up grid facts from the store`.

### Task 3: Summary and Discord for restart events

**Files:** Modify `src/outage_summary.rs`, `src/discord.rs`, `README.md`

- `enrich_restored`: when `data.restart && !end_known`, replace the summary's first line with the first line of `data.text` and append ` (last reading before the monitor went offline)` to the 🔋 line. No samples: leave `text` as set by the engine.
- `description_for(GridLost)`: `data.text` if present, else the existing SoC/home line.

- [ ] **Step 1: Failing tests** — `restart_unknown_end_swaps_first_line`, `restart_restore_without_samples_keeps_base_text`, discord `grid_lost_prefers_text`.
- [ ] **Step 2:** `cargo test --lib outage_summary discord::` — FAIL.
- [ ] **Step 3:** Implement; README line under alerts.
- [ ] **Step 4:** `cargo test` — PASS.
- [ ] **Step 5:** Commit `feat: restart notices in the summary and Discord`.

# Outage Summary Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When the grid comes back, the `grid_restored` event (Discord + event log) carries a summary of the outage built from the stored 30 s samples.

**Architecture:** The alert engine adds `start_ms`/`end_ms` to `grid_restored`. The alert task holds each `grid_restored` for 60 s, then reads the outage's samples from the store, fills the event's `data` (numbers + `text`) with a pure function in a new `outage_summary` module, and stores and sends it. Discord shows `data.text` as the description.

**Tech Stack:** Rust, tokio, rusqlite, serde_json, chrono. Tests: `cargo test`.

**Spec:** `docs/superpowers/specs/2026-11-18-outage-summary-design.md`

## Global Constraints

- Hold before summarising: 60 s after the `grid_restored` tick.
- "Battery only" / "Solar only" when the other share is under 2 %.
- Mention solar surplus (solar beyond the home's use) only when over 0.05 kWh.
- "(partial data)" when down samples cover under 80 % of the outage's 30 s slots.
- No down samples: the event is sent unchanged (title only, no description).
- Load figures come from the 30 s sample means; kWh per sample = W × 30 / 3 600 000.
- Times are local `HH:MM`; when start and end fall on different local dates, both carry the date (`%-d %b %H:%M`).
- Restore must never be lost: on shutdown, held events are finished immediately.

## Review Focus

- Outage across midnight: both times show the date (test in Task 2).
- Solar exceeding load all outage (battery charging): mix is "Solar only" and surplus line shows; battery share is never negative (test in Task 2).
- Service down for part of the outage (gap in samples): "(partial data: N% of readings)" line (test in Task 2).
- Shutdown during the 60 s hold: event still stored and sent (test in Task 4, `Held::take_all`, plus the shutdown path wired in `alert_task`).
- Zero home load in every sample: no mix line, no division by zero (test in Task 2).

---

### Task 1: Outage start and end in `grid_restored`

**Files:**
- Modify: `src/alerts.rs:246-258` (`check_grid`, restored branch) and tests

**Interfaces:**
- Produces: `grid_restored` data `{ "outage_s": i64, "start_ms": i64, "end_ms": i64 }`. `start_ms` = the outage start the engine already tracks (`outage_start_ms`, seeded after a restart, else `first_seen`); `end_ms` = `first_seen` of the restore. `outage_s == (end_ms - start_ms) / 1000`.

- [ ] **Step 1: Extend tests.** In `grid_restored_reports_duration` add `assert_eq!(all[1].data["start_ms"], T0 + 100_000); assert_eq!(all[1].data["end_ms"], T0 + 8_981_000);`. In `seeded_outage_start_used_when_grid_down_at_startup` add `assert_eq!(all[0].data["start_ms"], T0 - 3_600_000); assert_eq!(all[0].data["end_ms"], T0 + 10_000);`.
- [ ] **Step 2:** `cargo test --lib alerts::` — expect the two tests to FAIL (null != number).
- [ ] **Step 3:** Add the two fields in the restored branch.
- [ ] **Step 4:** `cargo test --lib alerts::` — PASS.
- [ ] **Step 5:** Commit `feat: record outage start and end on grid_restored`.

### Task 2: `outage_summary` module (pure)

**Files:**
- Create: `src/outage_summary.rs`
- Modify: `src/lib.rs` (add `pub mod outage_summary;`)

**Interfaces:**
- Consumes: `crate::aggregate::Sample`, `crate::alerts::{format_duration, local_hhmm}`, `crate::discord::format_power` (make it `pub(crate)` already is), `crate::energy::SLOT_S`.
- Produces:
  - `pub struct OutageSummary { pub soc_start: Option<u8>, pub soc_end: u8, pub load_avg_w: f64, pub load_max_w: f64, pub load_min_w: f64, pub load_kwh: f64, pub battery_kwh: f64, pub solar_kwh: f64, pub surplus_kwh: f64, pub coverage: f64 }`
  - `pub fn summarise(samples: &[Sample], start_ms: i64, end_ms: i64) -> Option<OutageSummary>` — `samples` sorted by ts, from the store query `start_s - 60 ..= end_s + 30` (Task 4). Down samples = `!grid_connected && ts > start_s && ts <= end_s + SLOT_S` (a sample covers `(ts-30, ts]`). `None` if no down samples. `soc_start` = SoC of the last sample with `ts <= start_s` (else the first down sample's); `soc_end` = last down sample's. Per down sample: `load = max(0, load_w)`, `solar_home = min(max(0, pv_w), load)`, `battery_home = load - solar_home`, `surplus = max(0, pv_w - load)`; sum each as kWh. `coverage = min(1, n_down / max(1, ceil((end_s - start_s) / 30)))`.
  - `pub fn summary_text(s: &OutageSummary, start_ms: i64, end_ms: i64) -> String` — lines joined by `\n`:
    1. `🕒 {start} → {end} ({format_duration((end_ms-start_ms)/1000)})`
    2. `🔋 Battery {soc_start}% → {soc_end}%` (`—` for a missing start)
    3. `🏠 Home avg {p} · peak {p} · low {p} · {load_kwh:.2} kWh` (`format_power`)
    4. Mix, only when `load_kwh > 0`: `⚡ Battery only ({b:.2} kWh)` / `⚡ Solar only ({s:.2} kWh)` / `⚡ Battery {bp}% ({b:.2} kWh) · Solar {sp}% ({s:.2} kWh)` with rounded percents summing to 100 (`sp = 100 - bp`).
    5. Only when `surplus_kwh > 0.05`: `☀️ Solar surplus {x:.2} kWh (to the battery)`
    6. Only when `coverage < 0.8`: `(partial data: {floor(coverage*100)}% of readings)`
  - `pub fn enrich_restored(e: &mut Event, samples: &[Sample])` — reads `start_ms`/`end_ms` from `e.data`; if either is missing or `summarise` is `None`, leaves `e` unchanged. Otherwise inserts into `e.data`: `soc_start, soc_end, load_avg_w, load_max_w, load_min_w, load_kwh, battery_kwh, solar_kwh, surplus_kwh, coverage, text`.

- [ ] **Step 1: Write failing tests** in `outage_summary.rs` with a helper `fn s(ts: i64, grid: bool, load: f32, pv: f32, soc: u8) -> Sample` (rest zero/default). Outage `start_ms = 1_000_000_000_000`, samples every 30 s.
  - `summarise_battery_only`: 1 up sample at `start_s` (soc 81), 4 down samples (load 1000, 2000, 500, 500; pv 0; soc 80,70,60,42) ending at `end_s = start_s + 120`. Expect `soc_start Some(81)`, `soc_end 42`, `load_max_w 2000`, `load_min_w 500`, `load_avg_w 1000`, `load_kwh ≈ 0.0333` (4000 W·slots × 30 / 3.6e6), `solar_kwh 0`, `coverage 1.0`; `summary_text` line 4 is `⚡ Battery only (0.03 kWh)`.
  - `summarise_mixed`: down samples load 1000, pv 250 → text contains `⚡ Battery 75% (` and `Solar 25% (`.
  - `solar_exceeding_load_is_solar_only_with_surplus`: load 500, pv 1500 for 4 samples → `battery_kwh == 0`, text contains `⚡ Solar only` and `☀️ Solar surplus 0.03 kWh (to the battery)`.
  - `gap_marks_partial`: outage of 10 slots, only 5 down samples → `coverage 0.5`, text ends with `(partial data: 50% of readings)`.
  - `zero_load_has_no_mix_line`: load 0 → text has no `⚡`.
  - `no_down_samples_is_none_and_event_unchanged`: only up samples → `summarise` is `None`; `enrich_restored` leaves `data == json!({"outage_s": 5, "start_ms": …, "end_ms": …})`.
  - `text_first_lines`: assert line 1 equals `format!("🕒 {} → {} (2m)", local_hhmm(start_ms), local_hhmm(end_ms))` and line 2 `🔋 Battery 81% → 42%`.
  - `across_midnight_shows_dates`: start 23:50 and end 00:20 next day in local time (build with `chrono::Local`) → line 1 contains both `%-d %b` dates.
  - `enrich_fills_data`: `data["soc_start"] == 81`, `data["text"]` is a string starting with `🕒`.
- [ ] **Step 2:** `cargo test --lib outage_summary` — FAIL (module empty / not defined).
- [ ] **Step 3:** Implement the three functions as specified above.
- [ ] **Step 4:** `cargo test --lib outage_summary` — PASS; `cargo clippy --all-targets` clean.
- [ ] **Step 5:** Commit `feat: build an outage summary from stored samples`.

### Task 3: Discord shows the summary

**Files:**
- Modify: `src/discord.rs:58` (`description_for`) and tests

**Interfaces:**
- Consumes: `grid_restored` `data.text` (Task 2).

- [ ] **Step 1:** In `new_kinds_colour_and_text_description` add `(EventKind::GridRestored, 0x2ECC71)`. Keep `description_omitted_by_default` (a `grid_restored` without `text` still has no description).
- [ ] **Step 2:** `cargo test --lib discord::` — FAIL.
- [ ] **Step 3:** Add `EventKind::GridRestored` to the `data["text"]` arm.
- [ ] **Step 4:** `cargo test --lib discord::` — PASS.
- [ ] **Step 5:** Commit `feat: show the outage summary in the grid restored message`.

### Task 4: Hold `grid_restored` in the alert task, then summarise, store and send

**Files:**
- Modify: `src/app.rs` (`alert_task`, `handle_tick`, tests)

**Interfaces:**
- Consumes: `enrich_restored` (Task 2), `Store::history(from_s, to_s, usize::MAX)`.
- Produces (private to `app.rs`):
  - `const RESTORE_HOLD: Duration = Duration::from_secs(60);`
  - `struct Held { items: Vec<(tokio::time::Instant, Event)> }` with `fn push(&mut self, due: Instant, e: Event)`, `fn next_due(&self) -> Option<Instant>`, `fn take_due(&mut self, now: Instant) -> Vec<Event>`, `fn take_all(&mut self) -> Vec<Event>`.
  - `fn summarise_restored(store: &Store, e: &mut Event)` — queries `start_s - 60 ..= end_s + 30` (from `data.start_ms`/`end_ms`, ms → s with `div_euclid`) and calls `enrich_restored`; on a store error logs a warning and leaves `e` unchanged.
  - `async fn emit(store: &Store, discord: &DiscordHandle, e: Event)` — the existing insert-then-notify body of `handle_tick`, factored out.

- [ ] **Step 1: Write failing tests** in `app.rs` tests:
  - `held_releases_in_due_order_and_take_all_drains`: push two events due at `now+60s` and `now+30s`; `next_due() == now+30s`; `take_due(now+30s)` returns one; `take_all()` returns the other; then `next_due()` is `None`.
  - `summarise_restored_fills_text_from_store`: temp store, insert one up sample and three down samples (via `Store::insert_sample`, build `Sample` like `aggregate` tests do), event with `start_ms`/`end_ms` matching → `data["text"]` is a string; with no samples → `data` unchanged.
- [ ] **Step 2:** `cargo test --lib app::` — FAIL.
- [ ] **Step 3: Implement.** `handle_tick` takes `&mut Held`: a `GridRestored` goes to `held.push(Instant::now() + RESTORE_HOLD, e)`; every other event goes to `emit` as today. In `alert_task`'s `select!`, add a branch `_ = tokio::time::sleep_until(next), if let Some(next) = held.next_due()` (compute `next` before the select; use a far-future instant when none and guard with `held.next_due().is_some()`) that, for each of `take_due(Instant::now())`, runs `summarise_restored` in `spawn_blocking` then `emit`. After the loop and the drain of buffered ticks, do the same for `take_all()` **before** `discord.close(DISCORD_FLUSH)`.
- [ ] **Step 4:** `cargo test` — all PASS (including `tests/app_integration.rs`); `cargo clippy --all-targets` clean.
- [ ] **Step 5:** Commit `feat: send the outage summary a minute after the grid comes back`.

### Task 5: Docs

**Files:**
- Modify: `README.md` (alerts section: the restored message now carries a summary, sent ~1 min after restore)

- [ ] **Step 1:** Add two lines to the README where `grid_restored` / Discord alerts are described.
- [ ] **Step 2:** Commit `docs: describe the outage summary`.

# Tabs and read-only insights (A–G) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split the UI into Live / Energy / Battery / Inverter tabs and add backup runtime, settings history, cost, health, solar, load heatmap and outage report, all read-only towards the inverter.

**Architecture:** Day-based figures are computed in Rust (`src/energy.rs`, served by `/api/energy` with browser-supplied local-midnight edges). New stored data: a `settings_log` table and grid min/max columns (schema migration 2). Presentation logic lives in pure, unit-tested TypeScript modules in `web/src/lib/`. Svelte components only render.

**Tech Stack:** Rust (axum 0.8, rusqlite, tokio-modbus, chrono without clock), Svelte 5 runes, SVG charts (`BarChart.svelte`), uPlot (Timeline only), vitest, svelte-check.

**Spec:** `docs/superpowers/specs/2026-11-17-tabs-and-insights-design.md`

## Global Constraints
- Read-only towards the inverter: Modbus function 0x03 only, no writes.
- The browser owns the time zone; day data is requested with local-midnight `edges` (unix s).
- History from before migration 2 has no values for new columns: show "—", never 0.
- Everything must render with 1–2 days of data, under the existing "not enough data yet" banner (`dataQuality`).
- Phone width: no horizontal page scroll; 16 px side gutter (existing `.wrap`).
- localStorage access is always wrapped in try/catch.
- Every estimate is labelled as an estimate.
- Each task ends with `make test` passing and `cd web && npx svelte-check` reporting no errors except the 2 existing `esrap` module errors.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus
1. Bad or old URL hash (`#foo`, `#energy/bogus`, empty) → Live tab, or Energy with "Balance". Never a blank page. *(Task 1 test)*
2. Runtime with SoC at or below the floor, unknown capacity, or near-zero draw → "At shutdown level" / "Set battery_kwh…" / "Solar is covering the home", never NaN or negative hours. *(Task 3 tests)*
3. An outage that crosses midnight or the range edge, or contains a data gap → one outage, `complete: false` at the edge or gap. *(Task 4 tests)*
4. Service restart with unchanged settings → no duplicate `settings_log` row. A clock change never creates a row. *(Task 5 test)*
5. A range crossing a month boundary or a tariff change, or a day before any tariff `from` → block position resets on the 1st; unpriced days show kWh only. *(Task 10 tests)*

---

### Task 1: Tab shell and hash route

No behaviour change except that the content is split across tabs.

**Files:**
- Create: `web/src/lib/route.ts`, `web/src/lib/route.test.ts`, `web/src/components/TabBar.svelte`
- Create: `web/src/tabs/LiveTab.svelte`, `web/src/tabs/EnergyTab.svelte`, `web/src/tabs/BatteryTab.svelte`, `web/src/tabs/InverterTab.svelte`
- Modify: `web/src/App.svelte` (becomes StatusBar + TabBar + the active tab), `web/src/components/TodayTiles.svelte` (navigates instead of `onselect`)

**Interfaces:**
- Produces: `type Tab = 'live' | 'energy' | 'battery' | 'inverter'`, `interface Route { tab: Tab; metric: View }`, `parseHash(hash: string): Route`, `formatHash(r: Route): string`, and `route` (a `$state` object kept in sync with `location.hash` through `hashchange`) plus `go(r: Partial<Route>)` in `web/src/lib/route.svelte.ts`. Pure functions go in `route.ts`, state in `route.svelte.ts`.

- [ ] **Step 1: Write failing tests** in `route.test.ts`:
```ts
expect(parseHash('')).toEqual({ tab: 'live', metric: 'balance' })
expect(parseHash('#energy')).toEqual({ tab: 'energy', metric: 'balance' })
expect(parseHash('#energy/import')).toEqual({ tab: 'energy', metric: 'import' })
expect(parseHash('#energy/bogus')).toEqual({ tab: 'energy', metric: 'balance' })
expect(parseHash('#foo')).toEqual({ tab: 'live', metric: 'balance' })
expect(formatHash({ tab: 'energy', metric: 'pv' })).toBe('#energy/pv')
expect(formatHash({ tab: 'battery', metric: 'balance' })).toBe('#battery')
```
- [ ] **Step 2:** Run `cd web && npx vitest run src/lib/route.test.ts`. Expected: FAIL (module missing).
- [ ] **Step 3:** Implement `route.ts` (valid metrics come from `METRICS` in `analysis.ts`) and `route.svelte.ts`.
- [ ] **Step 4:** Build the tabs:
  - **TabBar:** four `<a href="#…">` styled like the Timeline range tabs, with `aria-current="page"` on the active one; one row of equal buttons under the title on narrow screens.
  - **LiveTab:** PowerFlow + TodayTiles in `.top`, then Timeline + EventLog in `.lower`. Move the event, outage and range state out of `App.svelte` into it.
  - **EnergyTab:** `EnergyPanel` with `view` bound to `route.metric` (setting it calls `go({ metric })`) and no close button. Make `onclose` optional and hide the ✕ when it's absent.
  - **BatteryTab:** a placeholder heading, filled in by Task 2.
  - **InverterTab:** `SystemMode`, with the settings polling moved in from App and running only while mounted.
  - **App:** keeps StatusBar, `now`, the outage `since` logic (StatusBar needs it on every tab) and settings for the planner shutdown via a shared module. Settings are polled in `web/src/lib/settings.svelte.ts` (`settingsStore.snapshot`, `start()`/`stop()` reference-counted), and the Live (runtime floor, Task 3), Battery (planner) and Inverter tabs use it. It polls every 60 s while any of them is mounted (a deliberate change from the spec's "Inverter only": the runtime card needs register 217).
  - **TodayTiles:** a click calls `go({ tab: 'energy', metric: m })`. Remove `selected`, `onselect` and the ▾ hint; keep them as buttons with "Open in Energy" in the title.
- [ ] **Step 5:** Run `make test` and svelte-check: PASS.
- [ ] **Step 6:** Screenshot check against a copy of the live database (existing scratchpad Playwright setup, debug server on 127.0.0.1:8081). Check each tab at 1280 px and 390 px, and that a Today tile click lands on `#energy/<metric>` with that chip selected. Back returns to Live.
- [ ] **Step 7:** Commit `feat(web): Live / Energy / Battery / Inverter tabs`.

### Task 2: Shared energy data, battery assumptions, planner on the Battery tab

**Files:**
- Create: `web/src/lib/energyData.svelte.ts`, `web/src/lib/battery.ts`, `web/src/lib/battery.test.ts`, `web/src/lib/battery.svelte.ts`, `web/src/components/RangePicker.svelte`, `web/src/components/NightPlanner.svelte`
- Modify: `web/src/components/EnergyPanel.svelte` (drop the range picker, fetching and planner), `web/src/tabs/EnergyTab.svelte`, `web/src/tabs/BatteryTab.svelte`

**Interfaces:**
- Produces:
  - `energyData`: a `$state` with `range: EnergyRange`, `data: EnergyAnalysis | null`, `loading`, `failed`, `setRange(r)`, `refresh()`. The range is remembered in localStorage under `sunsynk.range`, defaulting to `{key:'7d'}`. One fetch is shared by the Energy and Battery tabs. Fetching happens only while at least one subscriber is mounted (`use()` returns a cleanup).
  - `RangePicker.svelte` (props: none; reads and writes `energyData`).
  - `resolveBattery(i: { inputCapacity: number|null; configKwh: number|null; estimateKwh: number|null; inputShutdown: number|null; registerShutdown: number|null; configShutdown: number }): { capacityKwh: number|null; capacitySource: 'input'|'config'|'estimate'|null; floor: number; floorSource: 'input'|'inverter'|'config' }` in `battery.ts`.
  - `batteryStore` in `battery.svelte.ts`: the planner inputs (the existing `sunsynk.planner` localStorage key and shape) plus a derived `resolved` from `resolveBattery`, fed by `energyData.data` and `settingsStore`.
- [ ] **Step 1: Failing tests** in `battery.test.ts`:
  - The input wins over config and estimate.
  - With no input and no config, `estimateKwh` is used with source `'estimate'`.
  - All null gives `capacityKwh: null`.
  - The shutdown order is input, then register, then config.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Move the planner markup and logic from EnergyPanel into `NightPlanner.svelte`, reading `batteryStore`. Same behaviour and copy; its suggested level stays `floor + reserve`, labelled "Suggested lowest level (shutdown + outage reserve)".
- [ ] **Step 4:** BatteryTab shows RangePicker + NightPlanner. EnergyTab shows RangePicker + EnergyPanel.
- [ ] **Step 5:** Run `make test`, svelte-check, and the screenshot check (planner numbers are identical to before for the same range). PASS.
- [ ] **Step 6:** Commit `refactor(web): shared energy data and battery assumptions; planner on Battery tab`.

### Task 3: A — backup runtime

**Files:**
- Create: `web/src/lib/runtime.ts`, `web/src/lib/runtime.test.ts`, `web/src/components/RuntimeCard.svelte`, `web/src/components/RuntimeTable.svelte`
- Modify: `web/src/lib/live.svelte.ts` (rolling means), `web/src/tabs/LiveTab.svelte`, `web/src/tabs/BatteryTab.svelte`

**Interfaces:**
- Consumes: `batteryStore.resolved` (Task 2), `live`.
- Produces:
  - `rollingMean(buf: [number, number][], now: number, windowMs: number): number | null` (pairs of `[ms, W]`).
  - `runtime(i: { soc: number; floor: number; capacityKwh: number|null; efficiency: number; drawW: number|null; now: number }): { availableKwh: number; minutes: number|null; until: number|null; state: 'ok'|'at-floor'|'no-capacity'|'solar' }`.
  - `live.drawBuf`: the last 5 min of `max(0, load − pv)`. `live.dischargeBuf`: the last 5 min of `max(0, battery_w)`.
- [ ] **Step 1: Failing tests** (`runtime.test.ts`):
```ts
// 11 kWh, 87% → 20%, eff 0.92: 67% × 11 × 0.92 = 6.7804 kWh; at 1400 W → 290.6 min
const r = runtime({ soc: 87, floor: 20, capacityKwh: 11, efficiency: 0.92, drawW: 1400, now: 0 })
expect(r.availableKwh).toBeCloseTo(6.7804, 3)
expect(r.minutes).toBeCloseTo(290.6, 0)
expect(r.until).toBe(Math.round(r.minutes! * 60_000))
expect(runtime({ ...base, soc: 20 }).state).toBe('at-floor')   // minutes 0, never negative
expect(runtime({ ...base, soc: 15 }).availableKwh).toBe(0)
expect(runtime({ ...base, capacityKwh: null }).state).toBe('no-capacity')
expect(runtime({ ...base, drawW: 10 }).state).toBe('solar')     // < 20 W counts as no draw
expect(rollingMean([[0, 100], [60_000, 300]], 90_000, 300_000)).toBe(200)
expect(rollingMean([[0, 100]], 400_000, 300_000)).toBeNull()
```
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. `live.svelte.ts` pushes into the buffers on each good tick and trims entries older than 5 min.
- [ ] **Step 4: RuntimeCard** on LiveTab, next to the TodayTiles (same grid cell, under them):
  - Normally it shows "At the current draw" from `drawBuf`, plus "At a typical night", which is the median `avg_load_w` of `usableNights` over the last 7 days. LiveTab fetches this from `api.energy(dayEdges({key:'7d'}, now))` every 10 min, separately from `energyData`.
  - The SoC bar marks the floor.
  - When `!reading.grid_connected` the card turns amber, moves above the PowerFlow on narrow screens, uses `dischargeBuf`, and reads "Grid down h:mm · ≈ X left · until about HH:MM".
  - The copy for each state comes from the spec. **RuntimeTable** on BatteryTab: runtime at 500/1000/1500/2000/3000 W from the current SoC.
- [ ] **Step 5:** Run `make test`, svelte-check, and a screenshot (simulate the outage case by stubbing `grid_connected:false` with the simulator config). PASS.
- [ ] **Step 6:** Commit `feat(web): backup runtime card and table`.

### Task 4: G — outage report

**Files:**
- Modify: `src/energy.rs` (+ tests), `web/src/lib/types.ts`
- Create: `web/src/lib/outages.ts`, `web/src/lib/outages.test.ts`, `web/src/components/OutageReport.svelte`
- Modify: `web/src/tabs/BatteryTab.svelte`

**Interfaces:**
- Produces:
  - Rust: `pub struct Outage { start: i64, end: i64, minutes: f64, soc_start: Option<u8>, soc_end: Option<u8>, kwh_from_battery: f64, avg_load_w: f64, complete: bool }` and `Analysis.outages: Vec<Outage>`. `start` is the ts of the first disconnected sample minus `SLOT_S`, `end` the ts of the last disconnected sample. `soc_start` is the SoC of the sample before.
  - TS: `EnergyOutage` mirrors it. `outageSummary(o: EnergyOutage[]): { count; totalMin; longestMin; avgMin }`, `wouldLast(o: EnergyOutage, startSoc: number, floor: number, capacityKwh: number): { ok: boolean; shortMin: number }`, and `byHour(o): number[]` (24 entries, minutes of outage per local hour).
- [ ] **Step 1: Failing Rust tests** in `energy.rs`:
  - `outage_spanning_midnight_is_one`: disconnected samples from 23:30 to 00:30 across two days give 1 outage, minutes ≈ 60, `complete: true`.
  - `outage_merges_short_reconnects`: two runs separated by 90 s give 1; separated by 3 min give 2.
  - `outage_at_range_edge_or_gap_incomplete`: a run touching the last sample before `edges.last()`, or containing a gap of more than 2 × SLOT_S, has `complete: false`.
  - `outage_energy_and_soc`: 120 samples at `battery_w = 1000` give `kwh_from_battery` ≈ 1.0, with `soc_start`/`soc_end` from the samples.
- [ ] **Step 2:** Run `cargo test energy::`. Expected: FAIL.
- [ ] **Step 3:** Implement in the existing sample loop. Merge runs whose gap is < 120 s. A missing-data gap inside a run sets `complete=false`.
- [ ] **Step 4: Failing TS tests** for `wouldLast`. Outage `kwh_from_battery: 3`, 11 kWh, floor 20:
  - start 60 → available 4.4, ok.
  - start 40 → 2.2, not ok, `shortMin = (3 − 2.2) / (3 / minutes)`.

  Also `outageSummary` on 2 outages of 30 and 90 min gives `{count:2,totalMin:120,longestMin:90,avgMin:60}`.
- [ ] **Step 5:** Implement and run `make test`. PASS.
- [ ] **Step 6: OutageReport.svelte** on BatteryTab:
  - Summary line and a 24-hour strip (SVG, 24 cells shaded by `byHour`).
  - Table with columns Date, Start, Length, SoC, and "Would {startSoc}% have lasted?", where `startSoc` comes from `batteryStore` inputs and `floor` from `resolved`.
  - Incomplete outages are marked "partial".
  - Empty state: "No outages in this range".
- [ ] **Step 7:** Screenshot check, then commit `feat: outage report on the Battery tab`.

### Task 5: Migration 2 — settings log and grid min/max recording

**Files:**
- Modify: `src/store.rs` (+ tests), `src/aggregate.rs` (+ tests), `src/app.rs`, `web/src/lib/types.ts`
- Create: `src/settings_log.rs`, and register it in `src/lib.rs`

**Interfaces:**
- Produces:
  - `Sample` gains `grid_v_min`, `grid_v_max`, `grid_hz_min` and `grid_hz_max`, all `Option<f32>`, appended to `RAW_COLS` and to `BUCKET_COLS` as `MIN(..)/MAX(..)`.
  - `Store::latest_settings_raw(&self) -> Result<Option<Vec<u16>>>`, `Store::insert_settings_raw(&self, ts_ms: i64, raw: &[u16]) -> Result<()>`, and `Store::settings_history(&self, from_ms: i64, to_ms: i64) -> Result<Vec<(i64, Vec<u16>)>>`, which includes the newest row before `from_ms` as the baseline.
  - `settings_log::run(rx: watch::Receiver<Option<SettingsSnapshot>>, store: Store, stop: watch::Receiver<bool>)`. It inserts when `snapshot.settings.raw` differs from the last stored raw (loaded at start), skipping registers in `settings::VOLATILE: &[u16]` (empty at first) for the comparison.
- [ ] **Step 1: Failing tests:**
  - `migration_2_adds_columns_and_table`: open a DB created at version 1 (run MIGRATION_1 by hand) and reopen it. Old rows read back with `grid_v_min == None`, and `user_version == 2`.
  - `settings_history_includes_baseline`: rows at 1000, 2000 and 3000 with `from=2500` return [2000, 3000].
  - `aggregator_tracks_grid_min_max`: readings at 228, 231 and 205 V give `grid_v_min == Some(205.0)` and `grid_v_max == Some(231.0)`. Disconnected readings are excluded, and a window with no connected readings gives `None`.
  - `settings_log_skips_unchanged`: drive `run` with the same raw twice, then a changed raw, then a restart (a new `run` on the same store) with the same raw. Exactly 2 rows.
- [ ] **Step 2:** Run `cargo test`. Expected: FAIL.
- [ ] **Step 3:** Implement:
  - `MIGRATION_2` = `ALTER TABLE samples ADD COLUMN grid_v_min REAL` (likewise for the other 3) plus `CREATE TABLE settings_log (ts_ms INTEGER PRIMARY KEY, raw TEXT NOT NULL)`, with `SCHEMA_VERSION = 2`.
  - `raw` is stored as a JSON array.
  - Spawn the logger in `app.rs` under `supervise("settings_log", …)`.
- [ ] **Step 4:** Run `make test`. PASS.
- [ ] **Step 5:** Commit `feat: schema 2 — record settings changes and grid voltage/frequency extremes`.

### Task 6: B — settings history

**Files:**
- Modify: `src/web.rs` (+ test), `web/src/lib/api.ts`, `web/src/lib/types.ts`, `web/src/tabs/InverterTab.svelte`
- Create: `web/src/lib/settingsDiff.ts`, `web/src/lib/settingsDiff.test.ts`, `web/src/components/SettingsHistory.svelte`

**Interfaces:**
- Consumes: `Store::settings_history` (Task 5) and `settings::decode`.
- Produces:
  - `GET /api/settings/history?from=&to=` (ms; `from < to`, otherwise 400 via `api_error`) returning `[{ ts_ms, settings }]`.
  - `api.settingsHistory(fromMs, toMs)`.
  - `diffSettings(a: InverterSettings, b: InverterSettings): string[]` and `nightAfter(changeMs: number, nights: EnergyNight[], days: EnergyDay[]): { night: EnergyNight; socMin: number|null; gridKwh: number; before: { socMin: number|null; gridKwh: number } | null } | null`.
- [ ] **Step 1: Failing tests** for `diffSettings`, with exact strings:
  - slot 6 SoC 100 → 60 gives `"Slot 6 (21:00–00:00) SoC 100% → 60%"`.
  - slot 2 grid charge true → false gives `"Slot 2 (05:00–09:00) grid charge on → off"`.
  - use_timer gives `"Use timer on → off"`.
  - shutdown 20 → 25 gives `"Shutdown SoC 20% → 25%"`.
  - a slot time change gives `"Slot 3 start 09:00 → 10:00"`.
  - an undecoded raw index 19 (register 236) 0 → 1 gives `"Register 236: 0 → 1"`.
  - identical settings give `[]`.

  For `nightAfter`, a change at 20:00 picks the night starting after it.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement:
  - Decoded fields are compared by name. Raw registers not covered by a decoded field are compared by index.
  - Night grid kWh is the sum of day `import_dark` for the days the night spans. That's an approximation, so label it "grid at night (approx.)".
  - `socMin` is the min SoC within the night from the day `soc_min` of the morning day (also approximate). The "before" figures are averages over up to 7 prior nights.
  - Rust handler test: empty DB returns `[]`, and a bad range returns 400.
- [ ] **Step 4: SettingsHistory.svelte** on InverterTab:
  - Fetches the last 90 days of changes and `api.energy` for the nights around them.
  - Newest first, showing time, the list of differences, and "Night after" with the before figures.
  - With only a baseline row: "Recording since {date}. Changes made on the inverter will appear here."
- [ ] **Step 5:** Run `make test`, svelte-check and a screenshot. Commit `feat: settings change history on the Inverter tab`.

### Task 7: F — load heatmap

**Files:** Modify `src/energy.rs` (+ test) and `web/src/lib/types.ts`. Create `web/src/lib/heatmap.ts` and `heatmap.test.ts`, and `web/src/components/LoadHeatmap.svelte`. Modify `web/src/tabs/EnergyTab.svelte`.

**Interfaces:**
- Produces:
  - `Day.load_hourly: Vec<Option<f64>>` with 24 entries: the mean `load_w` of samples in `[start + h·3600, +3600)`, or `None` if there are fewer than 60 samples.
  - TS `typicalRow(days: EnergyDay[]): (number|null)[]` (median per hour of non-null values), and `colour(w: number, maxW: number): string` (5-step sequential scale from the existing `--load` token, light to dark, as `color-mix`).
- [ ] **Step 1: Failing tests:**
  - Rust `load_hourly_means_and_gaps`: hour 0 full at 500 W gives `Some(500)`; hour 1 with 30 samples gives `None`.
  - TS: `typicalRow` of [100, null] and [300, 200] gives [200, 200].
- [ ] **Step 2:** Run them. Expected: FAIL. **Step 3:** Implement and pass.
- [ ] **Step 4: LoadHeatmap.svelte:**
  - SVG with a row per day (newest on top) plus a "Typical" row; 24 columns with 00/06/12/18 labels.
  - Cells are `<rect>` with `<title>` text "Tue 18 · 18:00–19:00 · 2.3 kW", plus tap-to-show using the same tooltip pattern as BarChart.
  - Null cells are hatched or empty, and there's a legend for the scale.
  - Rows shrink to a minimum of 8 px for 30d. Placed after the summary in EnergyTab.
- [ ] **Step 5:** Screenshot and `make test`. Commit `feat: load heatmap on the Energy tab`.

### Task 8: E — solar strings and throttled estimate

**Files:** Modify `src/energy.rs` (+ tests) and `web/src/lib/types.ts`. Create `web/src/lib/solar.ts` and `solar.test.ts`, and `web/src/components/SolarPanel.svelte`. Modify `web/src/tabs/EnergyTab.svelte`.

**Interfaces:**
- Produces:
  - `Day.pv1_kwh: f64`, `Day.pv2_kwh: f64` (integrated power), and `Day.throttled_kwh: Option<f64>` (`None` when coverage < 0.5).
  - TS `stringFlags(days: EnergyDay[]): { start: number; ratio: number; median: number; offPct: number }[]`, which returns only the days with `|ratio/median − 1| > 0.2`. ratio = pv2/pv1, days with pv1 < 0.5 kWh are skipped, and nothing is flagged with fewer than 3 usable days.
- [ ] **Step 1: Failing tests:**
  - Rust `throttled_against_best_day_envelope`: day 1 has pv 3000 W at 10:00–10:15 with SoC 80. Day 2 has 1000 W in the same slot with SoC 100 and grid 0. Day 2's throttled ≈ 2000 W × 0.25 h = 0.5 kWh; day 1's = 0.
  - Rust `pv_strings_integrated`.
  - TS `stringFlags` with ratios [0.6, 0.6, 0.6, 0.4] flags only the last, with offPct ≈ −33.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. This is the algorithm the spec only sketches:
```text
envelope[k] = max pv_w over all samples in the request whose (ts - its day.start) / 900 == k   (k in 0..96)
throttled(day) = Σ over the day's samples with soc ≥ FULL_SOC and |grid_w| < 50 and pv_w ≥ DAYLIGHT_W
                 of kwh(max(0, envelope[k] − pv_w))
```
  The envelope needs a first pass over the samples before the main loop.
- [ ] **Step 4: SolarPanel.svelte:**
  - BarChart stacked PV1/PV2 per day, the flags as text ("Thu 13: PV2 33% lower than usual"), and throttled per day plus the range total, labelled "Throttled while full (estimate: clouds count too)".
  - Intraday overlay: a day `<select>` (default today) loads `api.history(day.start, day.end - 1, 600)` and draws PV1/PV2 as two SVG polylines.
- [ ] **Step 5:** Screenshot and `make test`. Commit `feat: solar strings and throttled-solar estimate on the Energy tab`.

### Task 9: D — health

**Files:**
- Modify: `src/settings.rs` (clock decode + test), `src/source/mod.rs`, `src/source/modbus.rs`, `src/poller.rs` (`SettingsSnapshot.clock`), `src/main.rs` (probe prints the clock), `src/store.rs` (+ test), `src/web.rs` (+ test), `web/src/lib/types.ts`, `web/src/lib/api.ts`, `web/src/tabs/InverterTab.svelte`
- Create: `web/src/lib/health.ts`, `health.test.ts`, `web/src/components/HealthPanel.svelte`

**Interfaces:**
- Produces:
  - `pub const CLOCK_BLOCK: (u16, u16) = (22, 3)`.
  - `settings::decode_clock(b: &[u16]) -> Option<chrono::NaiveDateTime>`: year = 2000 + (b[0] >> 8), month = b[0] & 0xFF, day = b[1] >> 8, hour = b[1] & 0xFF, minute = b[2] >> 8, second = b[2] & 0xFF. Returns `None` if invalid.
  - `Source::read_clock() -> Result<Option<NaiveDateTime>>`, read right after the settings. Its failure is logged and gives `clock: None` without failing the settings.
  - `SettingsSnapshot.clock: Option<String>` (`"%Y-%m-%dT%H:%M:%S"`). It isn't part of `raw`, so it never touches `settings_log`.
  - `Store::health(&self, from: i64, to: i64) -> Result<Health>`, where `Health { battery_v, battery_temp_c, dc_temp_c, radiator_temp_c, grid_v, grid_hz: Option<MinMax>, sags: Vec<(i64, f32)>, swells: Vec<(i64, f32)>, fault_bits: u64 }` and `MinMax { min: f32, max: f32 }`.
    - `grid_v` uses `MIN(COALESCE(grid_v_min, grid_v))` and `MAX(COALESCE(grid_v_max, grid_v))` over connected samples.
    - sags are samples with `grid_v_min < 207`, swells those with `grid_v_max > 253`, each capped at the 200 most recent.
    - `fault_bits` is the OR over the range.
  - `GET /api/health?from=&to=` (unix s, `from < to`).
  - TS: `clockDrift(clock: string, snapshotMs: number): number` (seconds, inverter minus real; the clock string is read as local time) and `driftText(s): string` ("9 min slow", "2 min fast", "on time" within ±60 s).
- [ ] **Step 1: Failing tests:**
  - `decode_clock` of `[0x1A0B, 0x110E, 0x2A05]` gives 2026-11-17 14:42:05, and month 13 gives `None`.
  - `store_health_minmax_and_sags`: samples with grid_v_min 205 and 230 give 1 sag; an old row with NULL min falls back to grid_v.
  - Web handler returns 400 on a bad range.
  - TS `driftText(-570) === '10 min slow'` (rounded), `driftText(30) === 'on time'`.
- [ ] **Step 2:** Run them. Expected: FAIL. **Step 3:** Implement and pass. Fault codes in the UI come from bit numbers as `F01..F64`, the same as `Reading::fault_codes`. No decoding table.
- [ ] **Step 4: HealthPanel.svelte** on InverterTab, above SystemMode:
  - **"Now"** grid from `live.reading`: battery V/A/°C, DC and heatsink °C, grid V/Hz, inverter state, faults (or "none").
  - **Period** toggle Today / 7d with min/max per field ("—" when null), sag/swell counts with times, and 24 h sparklines (SVG polyline) of battery °C, heatsink °C and grid V from `api.history(now-86400, now, 288)`.
  - **Clock line:** "Inverter clock 9 min slow; the time slots run on the inverter's clock", hidden when `clock` is null.
- [ ] **Step 5:** Run `make test`, a screenshot, and `./target/release/sunsynk-monitor probe` on the real port to compare the clock with the inverter screen. That's read-only, but stop the service first only if the probe needs the port; if so, ask the user before stopping it. Commit `feat: health panel and inverter clock drift`.

### Task 10: C — cost and savings

**Files:**
- Modify: `src/config.rs` (+ tests), `src/energy.rs` (`Analysis.tariffs`), `src/web.rs`, `deploy/config.example.toml`, `README.md`, `web/src/lib/types.ts`, `web/src/lib/energyData.svelte.ts` (lead days), `web/src/components/NightPlanner.svelte`, `web/src/tabs/EnergyTab.svelte`
- Create: `web/src/lib/cost.ts`, `cost.test.ts`, `web/src/components/CostCard.svelte`

**Interfaces:**
- Produces:
  - Rust `pub struct Tariff { from: NaiveDate, vat: f64 (default 0.15), fixed_monthly: f64 (0), fixed_daily: f64 (0), blocks: Vec<(f64, f64)> }` as `Config.tariff: Vec<Tariff>` (TOML `[[tariff]]`), serialized with `from` as `"YYYY-MM-DD"`.
    - Validation: blocks non-empty, prices ≥ 0, sizes > 0 except the last, vat in [0, 1), `from` dates unique.
    - `Analysis.tariffs: Vec<Tariff>` sorted by `from`.
  - TS:
    - `tariffOn(tariffs: Tariff[], isoDate: string): Tariff | null`.
    - `priceDays(days: { start: number; kwh: number }[], tariffs: Tariff[]): (number | null)[]`. Energy cost only, incl. VAT. Days must be in date order and include every earlier day of their month that's in the input. The block counter resets at each local month change, and a day with no tariff gives `null`.
    - `fixedCharges(days: { start: number }[], tariffs): number`.
    - `monthProjection(mtdKwh: number, daysElapsed: number, daysInMonth: number, t: Tariff): number`.
    - `marginalRate(monthKwhSoFar: number, t: Tariff): number`, the incl.-VAT rate of the block reached.
  - `energyData` requests edges starting at the 1st of the range's first month. It exposes `days` (in range, for every existing consumer) and `leadDays` (before the range, used only by cost).
- [ ] **Step 1: Failing tests** in `cost.test.ts`, with blocks `[[350, 2.9046], [150, 3.3318], [0, 3.7964]]` and vat 0.15:
```ts
// two 200 kWh days in one month
expect(priceDays([d('2026-11-01', 200), d('2026-11-02', 200)], [t])).toEqual([
  close(200 * 2.9046 * 1.15), close((150 * 2.9046 + 50 * 3.3318) * 1.15)])
// month change resets: 400 on Oct 31, 10 on Nov 1 → Nov 1 at block 1
expect(priceDays([d('2026-10-31', 400), d('2026-11-01', 10)], [t])[1]).toBeCloseTo(10 * 2.9046 * 1.15)
// beyond 500 kWh reaches block 3
expect(priceDays([d('2026-11-01', 600)], [t])[0]).toBeCloseTo((350 * 2.9046 + 150 * 3.3318 + 100 * 3.7964) * 1.15)
// before any tariff → null
expect(priceDays([d('2026-06-30', 5)], [t /* from 2026-07-01 */])[0]).toBeNull()
// tariff change mid-range uses each day's tariff
// fixed: 210 monthly, 15 of 30 November days → 105 × 1.15
expect(fixedCharges(range('2026-11-01', 15), [t])).toBeCloseTo(105 * 1.15)
expect(marginalRate(400, t)).toBeCloseTo(3.3318 * 1.15)
```
  Rust tests: parsing the example `[[tariff]]` block, and rejecting empty blocks and vat ≥ 1.
- [ ] **Step 2:** Run them. Expected: FAIL. **Step 3:** Implement and pass.
- [ ] **Step 4: CostCard.svelte** on EnergyTab:
  - Grid energy cost for the range, plus fixed charges (shown separately), "Without solar and battery" (`totals.load` priced the same way), and "Saved" (energy only).
  - A "This month" line with month-to-date and projection.
  - Small print: "Priced as used; your token cost depends on when you buy. Only what passes through the inverter is counted."
  - With no tariff: kWh only, plus "Add a [[tariff]] to config.toml to see rand".
  - NightPlanner: "≈ R x per night" = `avgSavedKwh × marginalRate(this month's import so far)`.
- [ ] **Step 5:** Docs:
  - Add a commented example `[[tariff]]` to `deploy/config.example.toml`, with the owner's City Power figures from the spec.
  - Add a README "### Tariff" section explaining the blocks, VAT, `from` dates and the July change.
- [ ] **Step 6:** Run `make test` and a screenshot (with the tariff in the dev config). Commit `feat: cost and savings from a prepaid block tariff`.

### Task 11: Final check
- [ ] Run `make test`, `make build` and svelte-check. Screenshot all four tabs at 390 px and 1280 px against a copy of the live database. Then remind the user to add `[[tariff]]` and `[system] battery_kwh = 11.0` via sudo and run `./deploy/update.sh`. Migration 2 runs automatically on first start.

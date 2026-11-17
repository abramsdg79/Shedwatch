# Tabs and read-only insights (A–G): design

## Why
The system is a zero-export Sunsynk 5 kW single-phase inverter with 2 × Hubble
AM-2 5.5 kWh batteries (11 kWh nominal), set up as an outage backup: the grid
keeps the battery at 100%. The owner wants to start discharging the battery at
night to cut grid costs (City of Johannesburg / City Power prepaid), and needs
to know how low they can safely go, whether a change worked, what it saves in
rand, and whether the system is healthy and big enough.

Everything stays **read-only towards the inverter**: no Modbus writes, function
0x03 reads only.

## Goals
- A: Backup runtime: "if the grid fails now, how long until shutdown?"
- B: Settings history: record every change to the System Mode / battery
  registers and show what happened the night after.
- C: Cost and savings in rand, from a prepaid block tariff the owner enters.
- D: Health: temperatures, battery and grid electrical values, grid quality,
  fault bits, inverter clock drift.
- E: Solar: PV1 vs PV2 comparison and an estimate of solar throttled away
  while the battery is full (zero export).
- F: Load heatmap: hour of day × day.
- G: Outage report: every outage, its length, SoC used, and whether a lower
  starting SoC would have lasted.
- Reorganise the UI into tabs so the live view stays uncluttered.

## Non-goals
- Any write to the inverter.
- Notifications beyond the existing Discord alerts; CSV/MQTT export.
- Fetching City Power tariffs automatically (owner enters them).
- Decoding fault bits unless a reliable published map is found (see D).

## Anti-goals (would be a failure even if it works)
- The Live tab gets slower, busier or less glanceable than today.
- Estimates shown as if precise. Every estimate is labelled as one, and all
  analysis keeps the existing "not enough data yet" banner behaviour.

## Constraints
- Stack as today: Rust (axum 0.8, rusqlite, tokio-modbus), Svelte 5 runes,
  uPlot, SVG charts (BarChart.svelte), vitest + svelte-check, Rust unit tests.
- The browser owns the time zone (it sends local-midnight `edges` to
  `/api/energy`); keep it that way for new day-based data.
- Samples are 30 s aggregates of 1 s readings; history before a schema change
  has no values for new columns (show "—", never zero).
- Little data so far: everything must work and say so with 1–2 days.
- Phone width must work (no horizontal page scroll).

## Approaches considered
1. One long page, new panels stacked below: simple but very long on a phone
   and loads everything at once.
2. **Tabs (chosen by the owner):** Live / Energy / Battery / Inverter, each
   short and fetching only its own data.
3. Grow the Energy panel with more chips: smallest change, but health and
   settings history aren't energy questions and one panel would do it all.

## Layout (tabs)
```
 ⚡ Sunsynk   ● Live            [ Live ] [ Energy ] [ Battery ] [ Inverter ]
 Live      power flow + Today tiles + A runtime card · Timeline · event log
 Energy    range picker · daily bars + summary + sizing (existing panel) ·
           C cost · F load heatmap · E solar
 Battery   range picker · A runtime detail · night planner (moved) · G outages
 Inverter  System Mode (existing) · B settings history · D health
```
- Tab in the URL hash: `#live` (default), `#energy`, `#battery`, `#inverter`;
  `#energy/import` selects a metric. Back/forward work; no router library.
- Status bar (Live indicator / stale warning) and the SSE live connection stay
  on every tab.
- Today tiles navigate to `#energy/<metric>` instead of opening a panel inline.
  The inline Energy panel above the Timeline goes away.
- Energy and Battery share one range (7d / 30d / custom), remembered in
  localStorage (try/catch) and fetched once from `/api/energy`.
- Tabs that aren't shown don't fetch; Inverter keeps polling `/api/settings`
  every 60 s only while visible (the Live tab no longer shows System Mode).
- Tab bar: on narrow screens the four tabs fit in one row of equal buttons
  under the title; same visual language as the existing range tabs.

## Shared battery assumptions (decided in the tabs shell)
One set of battery inputs, used by A, G, the night planner and sizing so the
Battery tab never shows two different capacities or floors:
- **Capacity:** the planner's capacity input if the user typed one (what-if,
  localStorage), else `[system] battery_kwh`, else `capacity_estimate`.
- **Shutdown floor:** register 217 when known, else `[system] shutdown_soc`.
  A ("time until shutdown") and G ("would it have lasted", i.e. not shut down)
  use this floor. The planner's *suggested lowest level* is this floor plus the
  outage reserve, and is labelled as such.
- These live in one small store module (`lib/battery.svelte.ts`) read by the
  Live and Battery tabs; the planner's inputs edit it.

## A. Backup runtime
**Live tab card** next to the Today tiles:
```
┌─ Backup runtime ───────────────────────────┐
│  🔋 87%  ·  7.4 kWh above the 20% shutdown │
│  At the current draw (1.4 kW): ≈ 4 h 50 min → about 03:40
│  At a typical night (1.55 kW):  ≈ 4 h 20 min
│  ▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓░░░░░  floor 20%         │
└────────────────────────────────────────────┘
```
- Capacity: `[system] battery_kwh` if set, else `capacity_estimate`, else the
  card says "Set battery_kwh to see runtime".
- Floor: the inverter's shutdown SoC (register 217, from `/api/settings`) when
  known, else `[system] shutdown_soc`.
- Energy available = (SoC − floor)/100 × capacity × efficiency.
- "Current draw" = 5-minute rolling mean of max(0, load − pv) from live ticks
  (what the battery would supply if the grid failed now). If ≤ 0: "Solar is
  covering the home". "Typical night" = median `avg_load_w` of usable nights
  from `/api/energy` for the last 7 days (fetched once per 10 min on Live).
- **During an outage** (grid disconnected) the card turns amber, moves first,
  and uses the actual battery discharge (5-min mean of `battery_w` > 0):
  "Grid down 0:42 · ≈ 2 h 10 min left · until about 21:15".
- Battery tab shows the same numbers plus a small table of runtime at
  0.5 / 1 / 1.5 / 2 / 3 kW.
- Pure function `runtime(...)` in `lib/runtime.ts`, unit tested.

## B. Settings history
- New table (schema migration 2) `settings_log(ts_ms INTEGER PRIMARY KEY,
  raw TEXT NOT NULL)` holding registers 217–280 as a JSON array.
- The poller, after each successful settings read, inserts a row when `raw`
  differs from the latest stored row (load the latest row at start-up). First
  read after deploy always inserts (the baseline).
- `GET /api/settings/history?from=&to=` (ms) → `[{ts_ms, settings}]`, decoded
  with `settings::decode`, plus the row just before `from` as the baseline.
- Inverter tab: newest first; each entry lists the human differences against
  the previous row, e.g. "Slot 6 (21:00–00:00) SoC 100% → 60%",
  "Slot 2 grid charge on → off", "Use timer on → off"; registers not decoded
  show as "Register 236: 0 → 1".
- "Night after": for each change, the first night that starts after it (from
  `/api/energy` nights for that date): lowest SoC overnight and grid import
  that night, next to the average of the 7 nights before the change.
- If a single register changes on most reads (a value in the block turns out
  to be live, not a setting), exclude it from the comparison by a constant
  list in `settings.rs` and note it; the builder checks this on real data.
- History starts at deployment; the tab says so when there's only the baseline.

## C. Cost and savings
Config, one section per tariff period (City Power changes rates each July):
```toml
# City Power "Residential Prepaid High" (owner's figures, published excl. VAT)
[[tariff]]
from = "2026-07-01"          # local date this tariff applies from
vat = 0.15                   # added to every amount below; 0 if already incl.
fixed_monthly = 210.0        # R/month: service R70 + capacity R140
fixed_daily = 0.0            # R/day, if charged per day
# prepaid blocks per calendar month: [kWh in this block, R/kWh];
# the last block's size is ignored (unlimited)
blocks = [[350, 2.9046], [150, 3.3318], [0, 3.7964]]
```
Fixed charges are the same with or without solar, so they're shown in the
month's cost but never counted in "saved".
- Exposed to the browser in the `/api/energy` response as `tariffs`.
- Pricing (TypeScript, `lib/cost.ts`, unit tested): per calendar month, the
  day's grid import (counter totals) is priced in date order through the
  blocks, so block position carries across days within the month. A range
  that starts mid-month first walks that month's earlier days to find the
  starting block. Fixed charges: daily × days, monthly prorated by days in
  range. The tariff in force on each day is the latest with `from` ≤ day.
- "Without solar and battery": the home's load (counter `load`) priced the
  same way. Saved = without − actual.
- Energy tab cost card for the selected range: grid cost, without, saved, and
  a "This month" line with month-to-date and a projection (MTD daily mean ×
  days in month, priced through the blocks).
- Night planner gets "≈ R x per night" next to kWh moved off the grid, at the
  marginal (top reached) block rate this month.
- No tariff configured: cards show kWh and "Add a [[tariff]] to see rand".
- Blocks reset each calendar month (confirmed by the owner). City Power counts
  blocks against kWh *purchased* in the month, not used; the monitor only
  sees use, so it prices use as if tokens were bought as the energy was used.
  The card says so in small print ("priced as used; your token cost depends on
  when you buy"). Savings comparisons are unaffected in practice. Caveat shown in small print: only what passes through the
  inverter is counted.

## D. Health (Inverter tab)
- Battery current is shown under "Now" only (not stored; no column added).
  Period min/max of temperatures and battery voltage come from the 30 s
  averages already stored (good enough for slow-moving values); only the
  grid fields get true min/max columns.
- Now: battery V, A, temperature; DC and heatsink temperature; grid V, Hz;
  inverter state; fault bits (hex, "none" when 0).
- Selected period (today by default, 7d option): min/max of each, plus 24 h
  sparklines of temperatures and grid voltage (from `/api/history`).
- Grid quality: migration 2 also adds nullable `grid_v_min`, `grid_v_max`,
  `grid_hz_min`, `grid_hz_max` to `samples`, filled by the aggregator from the
  1 s readings while the grid is connected. Sags/swells = samples with min
  below 207 V or max above 253 V (230 V ± 10%, NRS 048); shown as counts and
  times. Downsampled history uses MIN/MAX for these. Older samples: "—".
- Inverter clock: read registers 22–24 (date/time, kellerza single_phase.py)
  alongside the settings read, read-only; show "Inverter clock 9 min slow"
  and warn that the time slots run on the inverter's clock. Expose in the
  settings snapshot. If the read fails, hide the line.
- Fault bits: raw unless the builder finds a published Sunsynk fault map
  (e.g. in kellerza/sunsynk) they trust; then decode with the source cited.
- New endpoint `GET /api/health?from=&to=` (ms) returning min/max per field
  and sag/swell events; sparklines use `/api/history`.

## E. Solar (Energy tab)
- `/api/energy` days gain `pv1_kwh`, `pv2_kwh` (integrated from samples).
- Daily stacked bars PV1/PV2, and the PV2/PV1 ratio per day against its own
  median over the range; days more than 20% off the median are flagged
  ("PV2 38% lower than usual"). The strings may differ in size/orientation, so
  only deviation from the norm is flagged, never the raw difference.
- Intraday overlay for a chosen day (PV1 vs PV2 lines), from `/api/history`.
- Throttled solar (rough, upper-bound estimate): build a per-15-minute
  "best day" envelope (max PV over the range per time slot); for slots where
  the battery was ≥ 99% and grid export ≈ 0, throttled += envelope − pv
  (≥ 0). Shown per day and in total, labelled "estimate: clouds count too".
  Computed in `src/energy.rs` (per-day `throttled_kwh`) given the envelope
  built over the requested edges.

## F. Load heatmap (Energy tab)
- `/api/energy` days gain `load_hourly: [f64|null; 24]` (mean W per hour slot
  `[start + h·3600, +3600)`, null when < 50% coverage).
- SVG grid: rows = days (newest at top), 24 columns, colour = mean kW on one
  sequential scale; a "Typical" row = median per hour. Hover/tap shows
  "Tue 18 · 18:00–19:00 · 2.3 kW". Works for 7d and 30d (rows shrink).

## G. Outage report (Battery tab)
- `/api/energy` gains `outages[]`: runs of `grid_connected = false` in the
  samples (merge runs separated by < 2 min), each with start, end, minutes,
  soc_start, soc_end, kwh_from_battery (∫ battery_w > 0), avg_load_w, and
  `complete` (false if it touches the range edge or a data gap).
- Summary: count, total time, longest, average; a 24 h strip showing when
  outages happen (load-shedding pattern).
- Table per outage, with "Would {startSoc}% have lasted?": energy needed is
  `kwh_from_battery`; ✓ if (startSoc − floor)/100 × capacity ≥ it, else ✗
  with the shortfall in minutes. `startSoc` is the planner's start SoC input.

## Order of work
1. Tabs shell (move existing pieces, no behaviour change).
2. A and G. 3. B (start recording early). 4. F, E. 5. D (with migration 2's
   grid columns; migration 2 itself lands with B). 6. C.
Each step: tests, `make test`, a screenshot check against a copy of the live
database, and its own commit.

## Left to the builder
Component split and file names beyond those named; exact styling within the
existing look; chart details (axes, tooltips); endpoint error shapes (follow
the existing `api_error`); how the 5-minute rolling means are kept.

# Outage summary on grid restore — design

## Intent

When the grid comes back, the Discord message should give a full report on
the outage instead of just "✅ Grid restored after 2h 28m": when it started and
ended, how long it lasted, battery SoC at the start and end, the home's load
(average, peak, lowest, total kWh), and where the home's power came from
(battery, solar, or a mix).

## Goals / non-goals

- Goal: one Discord message per outage, sent when the grid is confirmed back,
  with the summary in the embed description.
- Goal: the same summary text shows in the web event log (`data.text`).
- Goal: correct after a restart mid-outage (the start is already seeded from
  the stored `grid_lost`).
- Non-goal: exact instantaneous peaks. Load figures are from 30 s means.
- Anti-goal: two messages per restore, or the restore being lost.

## Approaches

1. **Stored 30 s samples, read at restore (chosen).** Survives restarts and
   matches the Outages panel. Peaks and lows are 30 s means.
2. Live 1 s readings kept in memory by the alert engine. Exact peaks, but a
   restart mid-outage loses the earlier part.
3. Both: totals from samples, peaks from memory. Most accurate, most code.

The user picked 1.

## Design

- **Engine** (`alerts.rs`): `GridRestored` data gains `start_ms` and `end_ms`
  (end = first tick seen with the grid back) alongside `outage_s`. No other change.
- **Delay**: the alert task holds a `GridRestored` for 60 s so the
  aggregator has stored the final samples, then builds the summary, stores the
  event and sends it to Discord. If the service is stopping, held events are
  finished at once with whatever samples exist, so the restore is never lost.
- **Summary** (pure function, new, beside `reports.rs`): from the samples in
  `[start_ms - 30 s, end_ms]` with `grid_connected = false`:
  - SoC start = the last sample before the outage (else the first down sample);
    SoC end = the last down sample.
  - Load average / peak / lowest from the samples' `load_w`; total kWh by
    integrating 30 s slots.
  - Mix per sample: solar to home = min(pv, load), battery = the rest; summed to
    kWh and shown as percentages. "Battery only" or "Solar only" when the other
    part is under 2 %. Solar made beyond the home's use (charging the
    battery) is mentioned when over 0.05 kWh.
  - Coverage under 80 % of the outage's slots adds "(partial data)".
  - No down samples (a very short outage): the plain message, no description.
- **Discord**: `GridRestored` gets the description from `data.text`, like the
  daily summary. Example:

  ```
  ✅ Grid restored after 2h 28m
  🕒 18:02 → 20:30 (2h 28m)
  🔋 Battery 81% → 42%
  🏠 Home avg 870 W · peak 2.41 kW · low 310 W · 2.15 kWh
  ⚡ Battery 92% (1.98 kWh) · Solar 8% (0.17 kWh)
  ```

  Times are local `HH:MM` (with the date when the outage crosses midnight),
  like the other reports.
- The summary numbers are also kept in `data` (`soc_start`, `soc_end`,
  `load_avg_w`, `load_max_w`, `load_min_w`, `load_kwh`, `battery_kwh`,
  `solar_kwh`) for later use.

## Left to the builder

The exact names of the helper and where it lives; how the held events are
timed in the alert task's select loop; the tests.

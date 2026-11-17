# Energy analysis panel: design

## Goal
Help decide whether the system is big enough (inverter, battery, solar), and
how far the battery can be run down overnight before switching from "backup,
always 100%" to "discharge at night to save on grid energy".

Context: a new deployment (little history), zero export, battery held at 100%
by the grid as an outage backup. All figures are shown even with little data,
under a "not enough data yet" warning that names how many full days there are.

## Backend: `GET /api/energy?edges=t0,t1,…,tn`
`edges` are unix seconds of local midnights (the browser owns the time zone,
like the rest of the UI): day i is `[t_i, t_{i+1})`. 2 to 401 edges, ascending.
Computed from the raw 30 s samples. Returns:

- `days[]`: coverage (share of 30 s slots present); counter totals (rise of
  the inverter's daily counters, carrying over the reset, like the timeline
  cards); home by source (power-integrated: solar first, then battery, then
  grid); grid import in daylight vs dark; peak home power and minutes above
  80% of the inverter rating; SoC min/max; minutes the battery sat full in
  daylight (with zero export, solar is being throttled then); outage minutes
  and the SoC drop during them.
- `nights[]` (between consecutive days): from the evening crossover (last time
  solar covered the home) to the morning crossover (first time it does again,
  capped at noon); the home's shortfall over that window (`∫ max(0, load − pv)`),
  that shortfall grossed up by `efficiency` (what the battery would have to
  supply), a cumulative curve at 15 min steps, and coverage.
- `capacity_estimate`: usable kWh per 100% SoC from discharge runs
  (Σ discharge kWh / Σ SoC drop), once there is at least 10% of drop to go on.
- `system`: the `[system]` config.

## Config `[system]`
`inverter_w` (5000), `battery_kwh` (unset: use the estimate), `pv_kwp`
(optional, informational), `shutdown_soc` (20), `efficiency` (0.92).

## Frontend: Energy panel
Opens above the timeline when a Today tile is clicked (that metric is
selected); clicking the selected tile again closes it. Range 7d / 30d / custom
dates.

1. Daily bars (SVG): one metric, or "Balance" (home stacked by source with a
   solar-total marker). Range total and daily average above.
2. Summary: totals, self-sufficiency, grid import daylight vs dark.
3. Sizing: inverter / battery / solar, each a verdict with its numbers.
4. Night planner: per-night battery % needed to reach the morning crossover;
   inputs for usable kWh, shutdown SoC and an outage reserve (hours at the
   average night load), all what-if (kept in the browser); outputs the
   suggested lowest discharge level, nights fully covered, when a typical night
   would reach the floor, and kWh per night moved off the grid.

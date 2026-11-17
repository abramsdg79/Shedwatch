# Test alert and new alerts: design

## Why
Discord alerts exist (grid, SoC thresholds, faults, comms) but have never been
proven to deliver on this install, and the owner is about to start discharging
the battery at night. They want to (a) confirm the webhook works, and (b) be
warned when the battery is getting short of backup.

## Goals
1. `sunsynk-monitor test-alert`: send one message through the real Discord
   path; print "sent" or the exact error. Run with sudo (reads /etc config).
2. **Outage runtime low:** during a grid outage, once per outage, alert when
   the estimated time to shutdown drops below `outage_runtime_min` (60).
   "Battery 31% · ≈ 45 min left at 1.4 kW · until about 21:40".
3. **Evening backup check:** at `evening_check_at` ("21:00") local time, if the
   battery at its current SoC could not carry the typical night load (median of
   the last 7 nights) to sunrise (median morning crossover of those nights),
   alert: "If the grid fails tonight, battery lasts ≈ 4 h 10 min at typical
   load (until about 01:10); sunrise ≈ 05:20." Silent when it would last.
4. **Daily summary:** at `daily_summary_at` ("07:00") local time, yesterday's
   solar, home, grid import/export, cost and saved in rand (if a tariff is
   set), lowest SoC, outages (count, total time).

Each of 2–4 has an on/off switch in `[alerts]`, default on.

## Non-goals
Writes to the inverter; other notification channels; per-alert Discord
channels; alerts in the browser.

## Constraints
- Same estimate as the UI: available = (SoC − floor)/100 × capacity ×
  efficiency for load-based draw; efficiency 1 for battery-discharge draw.
  Capacity = `[system] battery_kwh`, else the capacity estimate from stored
  data; floor = inverter register 217 (latest settings) else
  `[system] shutdown_soc`. Unknown capacity → alerts 2–3 stay silent (log once).
- Local time: the backend needs the machine's local time for 21:00/07:00 and
  day edges. Enable chrono's `clock` feature and use `chrono::Local`
  (reads /etc/localtime). South Africa has no DST; day edges are still built
  from local midnights.
- Scheduled alerts fire once per local day when the time is reached; a
  restart after the time does not re-send for that day if one was already
  stored (check the events table), and does not fire late by more than
  30 min (a service down at 07:00 skips that day's summary).
- New alerts are stored as events (they appear in the event log) and sent to
  Discord, like existing ones. The test alert is not stored.
- Cost in the summary uses the same block pricing as the browser (blocks
  reset each calendar month; prior days of the month set the block position;
  VAT added; fixed charges not included in a single day's figure).

## Approaches
1. **(chosen)** Outage-runtime inside the existing tick-driven `AlertEngine`
   (it already tracks the outage); scheduled alerts in a new small scheduler
   task that queries the store and reuses `energy::analyse`.
2. Everything in the AlertEngine: it has no store access and would need to
   carry days of samples. Rejected.
3. A separate cron/systemd timer calling a CLI subcommand: more moving parts
   for the owner to install. Rejected.

## Left to the builder
Embed colours/wording beyond the examples; module names; how the scheduler
sleeps (minute tick is fine).
